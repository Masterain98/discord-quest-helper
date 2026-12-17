use crate::launcher::PlatformBackend;
use crate::{
    CdpProbe, CdpProbeStatus, DiscordChannel, DiscordInstall, DiscordLaunchMode, LaunchError,
    RestoreFailure, RestoreResult, RunningCdpSession, StdCdpProbe, SystemPlatform,
};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessSnapshot {
    pub name: OsString,
    pub executable_path: Option<PathBuf>,
    pub cdp_port: Option<u16>,
}

pub fn list_running_discord_cdp_sessions() -> Result<Vec<RunningCdpSession>, LaunchError> {
    let installs = SystemPlatform.find_installs()?;
    let snapshots = process_snapshots();
    Ok(sessions_from_processes(
        &snapshots,
        &installs,
        &StdCdpProbe::default(),
    ))
}

pub fn list_running_desktop_cdp_sessions() -> Result<Vec<crate::DesktopCdpSession>, LaunchError> {
    let official_installs = SystemPlatform.find_installs()?;
    let (installations, _) = crate::discover_client_installations();
    let snapshots = process_snapshots();
    let mut sessions = Vec::new();
    let mut seen = HashSet::new();
    for process in &snapshots {
        let known_channel = classify_known_discord_process(process, &official_installs);
        let provider_id = if crate::is_vesktop_process_name(&process.name.to_string_lossy()) {
            crate::ProviderId::vesktop()
        } else if known_channel.is_some() {
            crate::ProviderId::official_discord()
        } else {
            continue;
        };
        let variant_id =
            known_channel.map(|channel| crate::VariantId(channel.as_str().to_string()));
        let matching_install = installations.iter().find(|install| {
            install.provider_id == provider_id && process_matches_installation(process, install)
        });
        if let Some(port) = process.cdp_port {
            let key = (
                provider_id.clone(),
                matching_install.map(|install| install.id.clone()),
                port,
            );
            if !seen.insert(key) {
                continue;
            }
            sessions.push(crate::DesktopCdpSession {
                provider_id,
                installation_id: matching_install.map(|install| install.id.clone()),
                variant_id: matching_install
                    .and_then(|install| install.variant_id.clone())
                    .or(variant_id),
                port,
                ownership: crate::SessionOwnership::ExternalAttached,
                executable_path: process.executable_path.clone(),
            });
        }
    }
    sessions.sort_by(|left, right| {
        left.provider_id
            .as_str()
            .cmp(right.provider_id.as_str())
            .then(left.port.cmp(&right.port))
    });
    Ok(sessions)
}

pub fn restore_desktop_client_to_normal(
    installation: &crate::ClientInstallation,
    port: u16,
) -> Result<(), LaunchError> {
    if let crate::LaunchTarget::Flatpak { app_id, command } = &installation.launch_target {
        if crate::launcher::flatpak_is_running(app_id, command.as_deref())? {
            crate::launcher::flatpak_kill(app_id, command.as_deref())?;
        }
        let started = Instant::now();
        while started.elapsed() < SHUTDOWN_TIMEOUT {
            if !crate::launcher::flatpak_is_running(app_id, command.as_deref())? {
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        if crate::launcher::flatpak_is_running(app_id, command.as_deref())? {
            return Err(LaunchError::ShutdownTimeout {
                timeout: SHUTDOWN_TIMEOUT,
            });
        }
        if crate::cdp::port_is_listening(port) {
            return Err(LaunchError::ProcessTermination {
                process: installation.display_name.clone(),
                details: format!(
                    "CDP endpoint on port {port} remained active after Flatpak shutdown"
                ),
            });
        }
        crate::launcher::flatpak_spawn(app_id, command.as_deref(), None)?;
        return Ok(());
    }
    let executable = installation_executable_path(installation).ok_or_else(|| {
        LaunchError::InvalidInstallation {
            details: "This launch target cannot yet be restored by executable path.".into(),
        }
    })?;
    terminate_installation_process_tree(executable)?;
    let mut system = System::new();
    let started = Instant::now();
    while started.elapsed() < SHUTDOWN_TIMEOUT {
        refresh_processes(&mut system);
        if !is_installation_running_in_system(&system, executable) {
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    refresh_processes(&mut system);
    if is_installation_running_in_system(&system, executable) {
        return Err(LaunchError::ShutdownTimeout {
            timeout: SHUTDOWN_TIMEOUT,
        });
    }
    if crate::cdp::port_is_listening(port) {
        return Err(LaunchError::ProcessTermination {
            process: installation.display_name.clone(),
            details: format!("CDP endpoint on port {port} remained active after shutdown"),
        });
    }
    if let Some(official) = crate::installation_as_official(installation) {
        SystemPlatform.spawn(&official, DiscordLaunchMode::Normal)?;
    } else if let Some(vesktop) = crate::installation_as_vesktop(installation) {
        crate::vesktop::spawn_vesktop(&vesktop, DiscordLaunchMode::Normal)?;
    } else {
        return Err(LaunchError::InvalidInstallation {
            details: "The provider does not expose a normal-mode launch target.".into(),
        });
    }
    Ok(())
}

pub fn restore_all_discord_to_normal() -> Result<RestoreResult, LaunchError> {
    let sessions = list_running_discord_cdp_sessions()?;
    Ok(restore_sessions_with_backends(
        &sessions,
        &SystemPlatform,
        &StdCdpProbe::default(),
    ))
}

pub(crate) fn sessions_from_processes<C: CdpProbe>(
    processes: &[ProcessSnapshot],
    installs: &[DiscordInstall],
    _probe: &C,
) -> Vec<RunningCdpSession> {
    let mut candidates = HashSet::new();
    for process in processes {
        let Some(channel) = classify_known_discord_process(process, installs) else {
            continue;
        };
        if let Some(port) = process.cdp_port {
            candidates.insert(RunningCdpSession { channel, port });
        }
    }

    let mut sessions: Vec<_> = candidates.into_iter().collect();
    sessions.sort_by_key(|session| (channel_order(session.channel), session.port));
    sessions
}

pub(crate) fn restore_sessions_with_backends<P: PlatformBackend, C: CdpProbe>(
    sessions: &[RunningCdpSession],
    platform: &P,
    probe: &C,
) -> RestoreResult {
    let mut result = RestoreResult::default();
    let mut channels = Vec::new();
    for channel in DiscordChannel::ALL {
        if sessions.iter().any(|session| session.channel == channel) {
            channels.push(channel);
        }
    }
    if channels.is_empty() {
        return result;
    }

    let installs = match platform.find_installs() {
        Ok(installs) => installs,
        Err(error) => {
            for channel in channels {
                result.failures.push(RestoreFailure {
                    channel,
                    error: error.to_string(),
                });
            }
            return result;
        }
    };

    for channel in channels {
        let Some(install) = installs
            .iter()
            .find(|install| install.channel == channel)
            .cloned()
        else {
            result.failures.push(RestoreFailure {
                channel,
                error: LaunchError::InstallNotFound {
                    channel: Some(channel),
                }
                .to_string(),
            });
            continue;
        };

        let restored = restore_channel(channel, &install, sessions, platform, probe);
        match restored {
            Ok(()) => result.restored.push(channel),
            Err(error) => result.failures.push(RestoreFailure { channel, error }),
        }
    }
    result
}

fn restore_channel<P: PlatformBackend, C: CdpProbe>(
    channel: DiscordChannel,
    install: &DiscordInstall,
    sessions: &[RunningCdpSession],
    platform: &P,
    probe: &C,
) -> Result<(), String> {
    platform
        .terminate(Some(channel))
        .map_err(|error| error.to_string())?;
    wait_for_running_state(platform, channel, false, SHUTDOWN_TIMEOUT)?;

    for port in sessions
        .iter()
        .filter(|session| session.channel == channel)
        .map(|session| session.port)
    {
        if !matches!(probe.probe(port), CdpProbeStatus::Unreachable) {
            return Err(format!(
                "Discord {} CDP endpoint on port {port} remained active after shutdown.",
                channel.display_name()
            ));
        }
    }

    platform
        .spawn(install, DiscordLaunchMode::Normal)
        .map_err(|error| error.to_string())?;
    wait_for_running_state(platform, channel, true, STARTUP_TIMEOUT).map_err(|error| {
        format!(
            "Discord {} was relaunched in normal mode, but startup verification failed: {error}",
            channel.display_name()
        )
    })?;

    for port in sessions
        .iter()
        .filter(|session| session.channel == channel)
        .map(|session| session.port)
    {
        if !matches!(probe.probe(port), CdpProbeStatus::Unreachable) {
            return Err(format!(
                "Discord {} restarted but CDP is still active on port {port}.",
                channel.display_name()
            ));
        }
    }
    Ok(())
}

fn wait_for_running_state<P: PlatformBackend>(
    platform: &P,
    channel: DiscordChannel,
    expected: bool,
    timeout: Duration,
) -> Result<(), String> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        let running = platform
            .is_running(Some(channel))
            .map_err(|error| error.to_string())?;
        if running == expected {
            return Ok(());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(if expected {
        format!(
            "Discord {} did not start within {} seconds.",
            channel.display_name(),
            timeout.as_secs()
        )
    } else {
        format!(
            "Discord {} did not exit within {} seconds.",
            channel.display_name(),
            timeout.as_secs()
        )
    })
}

fn process_snapshots() -> Vec<ProcessSnapshot> {
    let mut system = System::new();
    refresh_processes(&mut system);
    snapshots_from_system(&system)
}

fn snapshots_from_system(system: &System) -> Vec<ProcessSnapshot> {
    let port_for = cdp_port_resolver();
    system
        .processes()
        .values()
        .map(|process| ProcessSnapshot {
            name: process.name().to_os_string(),
            executable_path: process.exe().map(Path::to_path_buf),
            cdp_port: port_for(process),
        })
        .collect()
}

pub fn cdp_diagnostic_processes(
    installations: &[crate::ClientInstallation],
    selected_installation_id: Option<&crate::InstallationId>,
    requested_port: u16,
) -> Vec<crate::CdpDiagnosticProcess> {
    let mut system = System::new();
    refresh_processes(&mut system);
    let port_for = cdp_port_resolver();
    let mut diagnostics: Vec<_> = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            let name = process.name().to_string_lossy().into_owned();
            let provider_id = if crate::is_vesktop_process_name(&name) {
                Some(crate::ProviderId::vesktop())
            } else if channel_from_process_name(process.name()).is_some() {
                Some(crate::ProviderId::official_discord())
            } else if is_windows_equibop_executable(process.exe()) {
                Some(crate::ProviderId::equibop())
            } else {
                None
            };
            let remote_debugging_port = port_for(process);
            if provider_id.is_none() && remote_debugging_port != Some(requested_port) {
                return None;
            }
            let snapshot = ProcessSnapshot {
                name: process.name().to_os_string(),
                executable_path: process.exe().map(Path::to_path_buf),
                cdp_port: remote_debugging_port,
            };
            let matching_installation = installations
                .iter()
                .find(|installation| process_matches_installation(&snapshot, installation));
            let installation_id = matching_installation.map(|installation| installation.id.clone());
            Some(crate::CdpDiagnosticProcess {
                pid: pid.as_u32(),
                process_name: name,
                provider_id: provider_id.or_else(|| {
                    matching_installation.map(|installation| installation.provider_id.clone())
                }),
                is_selected_installation: selected_installation_id
                    .is_some_and(|selected| installation_id.as_ref() == Some(selected)),
                installation_id,
                executable_path: snapshot.executable_path,
                has_remote_debugging_port_arg: remote_debugging_port.is_some(),
                remote_debugging_port,
                start_time: Some(process.start_time()),
                process_start_id: process_start_id(pid.as_u32()),
            })
        })
        .collect();
    diagnostics.sort_by(|left, right| {
        right
            .is_selected_installation
            .cmp(&left.is_selected_installation)
            .then(left.process_name.cmp(&right.process_name))
            .then(left.pid.cmp(&right.pid))
    });
    diagnostics
}

fn refresh_processes(system: &mut System) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::Always)
            .without_tasks(),
    );
}

/// Check the identity of a previously observed process, including PID reuse.
pub fn process_instance_has_exited(pid: u32, start_id: u64) -> bool {
    if pid == 0 || start_id == 0 {
        return false;
    }
    let observed = process_start_id(pid);
    observed.map_or_else(|| os_confirms_process_exit(pid), |id| id != start_id)
}

#[cfg(windows)]
fn process_start_id(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    let result =
        unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    unsafe { CloseHandle(handle) };
    (result != 0)
        .then_some((u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime))
        .filter(|&ticks| ticks != 0)
}

#[cfg(target_os = "macos")]
fn process_start_id(pid: u32) -> Option<u64> {
    use nix::libc::{proc_bsdinfo, proc_pidinfo, PROC_PIDTBSDINFO};
    let mut info = std::mem::MaybeUninit::<proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<proc_bsdinfo>() as i32;
    let read = unsafe {
        proc_pidinfo(
            i32::try_from(pid).ok()?,
            PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
        .filter(|&micros| micros != 0)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn process_start_id(_: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn process_start_id(pid: u32) -> Option<u64> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The command name can contain spaces, right parentheses, or non-UTF-8
    // bytes. The remaining fields after the final parenthesis are ASCII.
    let end_of_name = stat.iter().rposition(|&byte| byte == b')')?;
    std::str::from_utf8(&stat[end_of_name + 1..])
        .ok()?
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
        .filter(|&ticks| ticks != 0)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_process_owns_listener(port: u16, pid: u32) -> bool {
    linux::Listeners::default().owns(port, pid)
}

#[cfg(unix)]
fn os_confirms_process_exit(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // Signal zero only checks existence. Permission errors are inconclusive.
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None) == Err(nix::errno::Errno::ESRCH)
}

#[cfg(windows)]
fn os_confirms_process_exit(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };

    // Asking only for SYNCHRONIZE avoids requiring permission to query details.
    // An access denial or a failed wait cannot establish exit.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if process.is_null() {
            return GetLastError() == ERROR_INVALID_PARAMETER;
        }
        let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        exited
    }
}

#[cfg(not(any(unix, windows)))]
fn os_confirms_process_exit(_pid: u32) -> bool {
    false
}

fn is_installation_running_in_system(system: &System, executable_path: &Path) -> bool {
    system.processes().values().any(|process| {
        process
            .exe()
            .is_some_and(|path| paths_refer_to_same_executable(path, executable_path))
    })
}

pub fn running_vesktop_installs() -> Vec<crate::VesktopInstall> {
    let mut seen = HashSet::new();
    process_snapshots()
        .into_iter()
        .filter(|process| crate::is_vesktop_process_name(&process.name.to_string_lossy()))
        .filter_map(|process| process.executable_path)
        .filter_map(crate::vesktop::vesktop_install_from_executable)
        .filter(|install| seen.insert(install.executable_path.clone()))
        .collect()
}

pub fn is_installation_running(executable_path: &Path) -> bool {
    process_snapshots().iter().any(|process| {
        process
            .executable_path
            .as_deref()
            .is_some_and(|path| paths_refer_to_same_executable(path, executable_path))
    })
}

pub fn is_client_installation_running(
    installation: &crate::ClientInstallation,
) -> Result<bool, LaunchError> {
    match &installation.launch_target {
        crate::LaunchTarget::Executable { path, .. }
        | crate::LaunchTarget::MacBundle {
            executable_path: path,
            ..
        } => Ok(is_installation_running(path)),
        crate::LaunchTarget::Flatpak { app_id, command } => {
            crate::launcher::flatpak_is_running(app_id, command.as_deref())
        }
    }
}

/// Terminates only the process tree whose root executable matches the exact
/// selected installation. Every target is revalidated by PID, start time, and
/// executable immediately before termination. `sysinfo` does not expose stable
/// cross-platform process handles, so this narrows PID-reuse risk without
/// claiming an OS-level race-free guarantee.
pub fn terminate_installation_process_tree(executable_path: &Path) -> Result<(), LaunchError> {
    terminate_matching_process_trees(|process| {
        process
            .exe()
            .is_some_and(|path| paths_refer_to_same_executable(path, executable_path))
    })
}

pub(crate) fn terminate_matching_process_trees(
    matches_root: impl Fn(&sysinfo::Process) -> bool,
) -> Result<(), LaunchError> {
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .without_tasks(),
    );
    let roots: HashSet<_> = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| matches_root(process).then_some((*pid, process.start_time())))
        .collect();
    if roots.is_empty() {
        return Ok(());
    }

    let mut targets: HashSet<_> = roots.iter().map(|(pid, _)| *pid).collect();
    loop {
        let previous_len = targets.len();
        for (pid, process) in system.processes() {
            if process
                .parent()
                .is_some_and(|parent| targets.contains(&parent))
            {
                targets.insert(*pid);
            }
        }
        if targets.len() == previous_len {
            break;
        }
    }

    let target_identities: HashMap<_, _> = targets
        .iter()
        .filter_map(|pid| {
            system.process(*pid).map(|process| {
                (
                    *pid,
                    (process.start_time(), process.exe().map(Path::to_path_buf)),
                )
            })
        })
        .collect();

    // Capture tray identities while the old callback windows still exist.
    // Every Windows termination entry point uses this same preparation.
    #[cfg(target_os = "windows")]
    let mut shutdown =
        crate::platform::windows::shutdown::WindowsShutdown::prepare(&system, &target_identities);
    #[cfg(target_os = "windows")]
    shutdown.request_graceful_exit();
    #[cfg(target_os = "windows")]
    shutdown.refresh_tray_icons();

    // Descendants first. Refreshing the process table before every kill keeps
    // the identity check as close as possible to the operation itself.
    let root_pids: HashSet<_> = roots.iter().map(|(pid, _)| *pid).collect();
    let mut ordered: Vec<_> = targets.into_iter().collect();
    ordered.sort_by_key(|pid| root_pids.contains(pid));
    let mut current = System::new();
    for pid in ordered {
        let Some((expected_start, expected_executable)) = target_identities.get(&pid) else {
            continue;
        };
        refresh_processes(&mut current);
        let Some(process) = current.process(pid) else {
            continue;
        };
        if process.start_time() != *expected_start
            || process.exe().map(Path::to_path_buf) != *expected_executable
        {
            continue;
        }
        if !process.kill() {
            // Electron may tear down several children when one exits. A failed
            // kill is only a permission/termination failure if the same process
            // identity is still alive after refreshing the OS process table.
            let deadline = Instant::now() + Duration::from_millis(250);
            let still_alive = loop {
                refresh_processes(&mut current);
                let same_identity = current.process(pid).is_some_and(|process| {
                    process.start_time() == *expected_start
                        && process.exe().map(Path::to_path_buf) == *expected_executable
                });
                if !same_identity || Instant::now() >= deadline {
                    break same_identity;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            if !still_alive {
                continue;
            }
            return Err(LaunchError::ProcessTermination {
                process: pid.to_string(),
                details: format!(
                    "the process for '{}' refused termination",
                    expected_executable
                        .as_deref()
                        .unwrap_or(Path::new("unknown"))
                        .display()
                ),
            });
        }
    }
    #[cfg(target_os = "windows")]
    shutdown.finish()?;
    Ok(())
}

fn classify_known_discord_process(
    process: &ProcessSnapshot,
    installs: &[DiscordInstall],
) -> Option<DiscordChannel> {
    let name_channel = channel_from_process_name(&process.name)?;
    let executable_path = process.executable_path.as_deref()?;
    installs.iter().find_map(|install| {
        (install.channel == name_channel
            && paths_refer_to_same_executable(executable_path, &install.executable_path))
        .then_some(name_channel)
    })
}

fn channel_from_process_name(name: &OsStr) -> Option<DiscordChannel> {
    match name.to_string_lossy().to_ascii_lowercase().as_str() {
        "discord" | "discord.exe" => Some(DiscordChannel::Stable),
        "discordptb" | "discordptb.exe" | "discord-ptb" | "discord ptb" => {
            Some(DiscordChannel::Ptb)
        }
        "discordcanary" | "discordcanary.exe" | "discord-canary" | "discord canary" => {
            Some(DiscordChannel::Canary)
        }
        _ => None,
    }
}

fn paths_refer_to_same_executable(left: &Path, right: &Path) -> bool {
    crate::same_executable_path(left, right)
}

fn installation_executable_path(install: &crate::ClientInstallation) -> Option<&Path> {
    match &install.launch_target {
        crate::LaunchTarget::Executable { path, .. } => Some(path),
        crate::LaunchTarget::MacBundle {
            executable_path, ..
        } => Some(executable_path),
        crate::LaunchTarget::Flatpak { .. } => None,
    }
}

pub fn inspect_cdp_port_owner(port: u16) -> crate::CdpPortOwner {
    let mut system = System::new();
    refresh_processes(&mut system);
    #[cfg(target_os = "windows")]
    if crate::platform::windows::shutdown::unique_loopback_listener_pid(port)
        .and_then(|pid| system.process(sysinfo::Pid::from_u32(pid)))
        .is_some_and(|process| is_windows_equibop_executable(process.exe()))
    {
        return crate::CdpPortOwner::Equibop;
    }
    classify_cdp_port_owner(&snapshots_from_system(&system), port)
}

fn is_windows_equibop_executable(executable: Option<&Path>) -> bool {
    cfg!(target_os = "windows")
        && executable
            .and_then(Path::file_name)
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("equibop.exe"))
}

pub(crate) fn cdp_port_matches_installation(
    port: u16,
    installation: &crate::ClientInstallation,
) -> bool {
    cdp_port_matches_installation_in(&process_snapshots(), port, installation)
}

fn cdp_port_matches_installation_in(
    processes: &[ProcessSnapshot],
    port: u16,
    installation: &crate::ClientInstallation,
) -> bool {
    processes.iter().any(|process| {
        process.cdp_port == Some(port) && process_matches_installation(process, installation)
    })
}

fn process_matches_installation(
    process: &ProcessSnapshot,
    installation: &crate::ClientInstallation,
) -> bool {
    match &installation.launch_target {
        crate::LaunchTarget::Executable { path, .. } => process
            .executable_path
            .as_deref()
            .is_some_and(|running| paths_refer_to_same_executable(running, path)),
        crate::LaunchTarget::MacBundle {
            executable_path, ..
        } => process
            .executable_path
            .as_deref()
            .is_some_and(|running| paths_refer_to_same_executable(running, executable_path)),
        crate::LaunchTarget::Flatpak { .. } => {
            installation.provider_id == crate::ProviderId::vesktop()
                && process
                    .executable_path
                    .as_deref()
                    .is_some_and(|path| path.starts_with("/app"))
                && crate::is_vesktop_process_name(&process.name.to_string_lossy())
        }
    }
}

pub(crate) fn classify_cdp_port_owner(
    processes: &[ProcessSnapshot],
    port: u16,
) -> crate::CdpPortOwner {
    let mut official = false;
    let mut vesktop = false;
    let mut other = false;
    for process in processes {
        if process.cdp_port != Some(port) {
            continue;
        }
        let name = process.name.to_string_lossy();
        if crate::is_vesktop_process_name(&name) {
            vesktop = true;
        } else if channel_from_process_name(&process.name).is_some() {
            official = true;
        } else {
            other = true;
        }
    }
    match (official, vesktop, other) {
        (false, false, false) => crate::CdpPortOwner::None,
        (true, false, _) => crate::CdpPortOwner::Official,
        (false, true, _) => crate::CdpPortOwner::Vesktop,
        _ => crate::CdpPortOwner::Other,
    }
}

#[cfg(target_os = "linux")]
mod linux;

// One resolver per process-table refresh. Never reuse socket data across scans.
fn cdp_port_resolver() -> impl Fn(&sysinfo::Process) -> Option<u16> {
    #[cfg(target_os = "linux")]
    let listeners = linux::Listeners::default();
    move |process| {
        #[cfg(target_os = "linux")]
        if let [title] = process.cmd() {
            if !title.as_encoded_bytes().starts_with(b"-") {
                return listeners.merged_port(
                    process.pid().as_u32(),
                    process.name(),
                    process.exe(),
                    title,
                );
            }
        }
        parse_cdp_port(process.cmd())
    }
}

pub(crate) fn parse_cdp_port(arguments: &[impl AsRef<OsStr>]) -> Option<u16> {
    port_from_fields(arguments.iter().map(|arg| arg.as_ref().as_encoded_bytes()))
}

fn port_from_fields<'a>(fields: impl Iterator<Item = &'a [u8]>) -> Option<u16> {
    // Chromium replaces earlier switches even when the last value is invalid.
    // Select the final raw value before validating it.
    let mut value = None;
    for field in fields {
        if field == b"--" {
            break;
        }
        if field == b"--remote-debugging-port" {
            value = Some(&b""[..]);
        } else if let Some(raw) = field.strip_prefix(b"--remote-debugging-port=") {
            value = Some(raw);
        }
    }
    let raw = value?;
    if !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(raw)
        .ok()?
        .parse::<u16>()
        .ok()
        .filter(|&port| port != 0)
}

const fn channel_order(channel: DiscordChannel) -> u8 {
    match channel {
        DiscordChannel::Stable => 0,
        DiscordChannel::Ptb => 1,
        DiscordChannel::Canary => 2,
    }
}

#[cfg(test)]
mod tests {
    #[cfg(any(unix, windows))]
    #[test]
    fn native_process_check_preserves_a_live_pid() {
        assert!(!super::os_confirms_process_exit(std::process::id()));
    }
    #[test]
    fn process_identity_distinguishes_the_original_instance_from_pid_reuse() {
        let pid = sysinfo::get_current_pid().unwrap();
        let started = super::process_start_id(pid.as_u32()).unwrap();
        assert_ne!(started, 0);
        assert!(!super::process_instance_has_exited(pid.as_u32(), started));
        assert!(super::process_instance_has_exited(
            pid.as_u32(),
            started + 1
        ));
        assert!(!super::process_instance_has_exited(pid.as_u32(), 0));
    }
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct Probe(HashSet<u16>);

    impl CdpProbe for Probe {
        fn probe(&self, port: u16) -> CdpProbeStatus {
            if self.0.contains(&port) {
                CdpProbeStatus::DiscordReady { target_title: None }
            } else {
                CdpProbeStatus::Unreachable
            }
        }
    }

    fn install(channel: DiscordChannel, path: &str) -> DiscordInstall {
        DiscordInstall {
            channel,
            executable_path: PathBuf::from(path),
            working_dir: PathBuf::from("C:\\Discord"),
        }
    }

    #[test]
    fn discovers_known_process_sessions_even_when_renderer_is_not_ready() {
        let installs = vec![install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe")];
        let discord = ProcessSnapshot {
            name: "Discord.exe".into(),
            executable_path: Some("C:\\Discord\\Discord.exe".into()),
            cdp_port: parse_cdp_port(&["Discord.exe", "--remote-debugging-port=9223"]),
        };
        let unrelated = ProcessSnapshot {
            name: "chrome.exe".into(),
            executable_path: Some("C:\\Chrome\\chrome.exe".into()),
            cdp_port: parse_cdp_port(&["chrome.exe", "--remote-debugging-port=9223"]),
        };
        let invalid = ProcessSnapshot {
            cdp_port: parse_cdp_port(&["Discord.exe", "--remote-debugging-port=0"]),
            ..discord.clone()
        };
        let sessions = sessions_from_processes(
            &[discord.clone(), discord, unrelated, invalid],
            &installs,
            &Probe(HashSet::new()),
        );
        assert_eq!(
            sessions,
            vec![RunningCdpSession {
                channel: DiscordChannel::Stable,
                port: 9223
            }]
        );
    }

    #[test]
    fn strict_arguments_preserve_boundaries_and_use_the_last_switch() {
        let first = "--remote-debugging-port=9223";
        let last = "--remote-debugging-port=9224";
        let text = "--user-data-dir=/home/profile --remote-debugging-port=9223";
        assert_eq!(parse_cdp_port(&["Discord", text]), None);
        assert_eq!(parse_cdp_port(&["Discord", text, last]), Some(9224));
        assert_eq!(parse_cdp_port(&["Discord", last, text]), Some(9224));
        assert_eq!(parse_cdp_port(&["Discord", first, last]), Some(9224));
        assert_eq!(parse_cdp_port(&[first, first]), Some(9223));
        assert_eq!(parse_cdp_port(&[first, "--", last]), Some(9223));
        assert_eq!(parse_cdp_port(&["--", first]), None);
        assert_eq!(
            parse_cdp_port(&["/opt/Discord --remote-debugging-port=9224"]),
            None
        );
        assert_eq!(parse_cdp_port(&["--remote-debugging-port=1"]), Some(1));
        assert_eq!(
            parse_cdp_port(&["--remote-debugging-port=65535"]),
            Some(65535)
        );
        assert_eq!(parse_cdp_port(&[first, "--remote-debugging-port"]), None);
        for invalid in [
            "",
            "0",
            "-1",
            "+9224",
            "65536",
            "92241x",
            "9224 --foo",
            " 9224",
            "9224 ",
        ] {
            let arg = format!("--remote-debugging-port={invalid}");
            assert_eq!(parse_cdp_port(&[first, &arg]), None, "{invalid:?}");
            assert_eq!(parse_cdp_port(&[arg.as_str(), first]), Some(9223));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn merged_title_identifies_only_the_listening_discord_process() {
        use std::net::TcpListener;
        use std::os::unix::ffi::OsStringExt;

        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let pid = std::process::id();
        let listeners = linux::Listeners::default();
        let name = OsStr::new("Discord");
        let exe = Path::new("/home/user/.config/discord/app-1.0.174/Discord");
        let merged = format!(
            "{} --remote-debugging-port={port} --disable-gpu",
            exe.display()
        );
        let resolve = |pid, title: &OsStr| listeners.merged_port(pid, name, Some(exe), title);
        let discord = ProcessSnapshot {
            name: name.into(),
            executable_path: Some(exe.into()),
            cdp_port: resolve(pid, merged.as_ref()),
        };
        let renderer = ProcessSnapshot {
            cdp_port: resolve(u32::MAX, merged.as_ref()),
            ..discord.clone()
        };
        assert_eq!(renderer.cdp_port, None);
        let processes = [discord, renderer];
        assert_eq!(
            sessions_from_processes(
                &processes,
                &[install(DiscordChannel::Stable, exe.to_str().unwrap())],
                &Probe(HashSet::new()),
            ),
            vec![RunningCdpSession {
                channel: DiscordChannel::Stable,
                port
            }]
        );
        assert_eq!(
            classify_cdp_port_owner(&processes, port),
            crate::CdpPortOwner::Official
        );

        let path = OsString::from_vec(b"/home/\xff/My Client/Discord".to_vec());
        let mut title = path.clone();
        title.push(format!(
            " --remote-debugging-port=1 --remote-debugging-port={port}"
        ));
        assert_eq!(
            listeners.merged_port(pid, name, Some(Path::new(&path)), &title),
            Some(port)
        );
        assert_eq!(
            listeners.merged_port(pid, OsStr::new("chrome"), Some(exe), merged.as_ref()),
            None
        );
        assert_eq!(
            resolve(pid, format!("{merged} --remote-debugging-port=0").as_ref()),
            None
        );
        assert_eq!(
            resolve(
                pid,
                format!("Discord -- --remote-debugging-port={port}").as_ref()
            ),
            None
        );
        assert_eq!(
            resolve(
                pid,
                format!("--profile=test --remote-debugging-port={port}").as_ref()
            ),
            None
        );
        drop(socket);
        assert_eq!(
            linux::Listeners::default().merged_port(pid, name, Some(exe), merged.as_ref()),
            None
        );
    }

    #[test]
    fn vesktop_is_not_classified_as_a_discord_release_channel() {
        assert_eq!(channel_from_process_name(OsStr::new("vesktop.exe")), None);
        assert_eq!(channel_from_process_name(OsStr::new("Vesktop")), None);
        let installs = vec![install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe")];
        let vesktop = ProcessSnapshot {
            name: "vesktop.exe".into(),
            executable_path: Some("C:\\Users\\user\\AppData\\Local\\vesktop\\vesktop.exe".into()),
            cdp_port: parse_cdp_port(&["vesktop.exe", "--remote-debugging-port=9223"]),
        };
        assert!(classify_known_discord_process(&vesktop, &installs).is_none());
        assert!(
            sessions_from_processes(&[vesktop], &installs, &Probe(HashSet::from([9223])))
                .is_empty()
        );
    }

    #[test]
    fn classifies_which_desktop_client_owns_a_cdp_port() {
        let official = ProcessSnapshot {
            name: "Discord.exe".into(),
            executable_path: Some("C:\\Discord\\Discord.exe".into()),
            cdp_port: parse_cdp_port(&["Discord.exe", "--remote-debugging-port=9223"]),
        };
        let vesktop = ProcessSnapshot {
            name: "vesktop.exe".into(),
            executable_path: Some("C:\\vesktop\\vesktop.exe".into()),
            cdp_port: parse_cdp_port(&["vesktop.exe", "--remote-debugging-port=9223"]),
        };
        assert_eq!(
            classify_cdp_port_owner(std::slice::from_ref(&official), 9223),
            crate::CdpPortOwner::Official
        );
        assert_eq!(
            classify_cdp_port_owner(std::slice::from_ref(&vesktop), 9223),
            crate::CdpPortOwner::Vesktop
        );
        assert_eq!(
            classify_cdp_port_owner(&[official, vesktop], 9223),
            crate::CdpPortOwner::Other
        );
        assert_eq!(
            classify_cdp_port_owner(&[], 9223),
            crate::CdpPortOwner::None
        );
    }

    #[test]
    fn explicit_installation_owner_requires_the_exact_executable() {
        let selected = crate::custom_executable_installation(
            &crate::ProviderId::vesktop(),
            PathBuf::from("C:\\Portable A\\vesktop.exe"),
        )
        .expect("named Vesktop executable is a valid locator");
        let processes = vec![ProcessSnapshot {
            name: OsString::from("vesktop.exe"),
            executable_path: Some(PathBuf::from("C:\\Portable B\\vesktop.exe")),
            cdp_port: Some(9223),
        }];

        assert!(!cdp_port_matches_installation_in(
            &processes, 9223, &selected
        ));
    }

    #[test]
    fn flatpak_vesktop_process_matches_the_flatpak_installation() {
        let installation = crate::ClientInstallation {
            id: crate::InstallationId("vencord.vesktop:flatpak".into()),
            provider_id: crate::ProviderId::vesktop(),
            variant_id: Some(crate::VariantId("flatpak".into())),
            display_name: "Vesktop (Flatpak)".into(),
            source: crate::DiscoverySource::OsMetadata,
            launch_target: crate::LaunchTarget::Flatpak {
                app_id: "dev.vencord.Vesktop".into(),
                command: Some("flatpak".into()),
            },
            capabilities: crate::ClientCapabilities {
                cdp: true,
                local_token: false,
                restore_normal: true,
            },
            validation: crate::ValidationState::Valid,
        };
        let process = ProcessSnapshot {
            name: OsString::from("vesktop"),
            executable_path: Some(PathBuf::from("/app/bin/vesktop")),
            cdp_port: Some(9223),
        };

        assert!(process_matches_installation(&process, &installation));
        assert!(cdp_port_matches_installation_in(
            &[process],
            9223,
            &installation
        ));
    }

    #[test]
    fn recognizes_space_separated_macos_channel_names() {
        assert_eq!(
            channel_from_process_name(OsStr::new("Discord PTB")),
            Some(DiscordChannel::Ptb)
        );
        assert_eq!(
            channel_from_process_name(OsStr::new("Discord Canary")),
            Some(DiscordChannel::Canary)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn resolves_equivalent_windows_path_representations() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "discord-cdp-path-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let executable = directory.join("Discord.exe");
        std::fs::File::create(&executable).unwrap();
        let verbatim = PathBuf::from(format!(r"\\?\{}", executable.display()));

        assert!(paths_refer_to_same_executable(&executable, &verbatim));

        std::fs::remove_file(executable).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    struct RestorePlatform {
        installs: Vec<DiscordInstall>,
        running: Mutex<HashMap<DiscordChannel, bool>>,
        spawned: Mutex<Vec<(DiscordChannel, DiscordLaunchMode)>>,
    }

    impl PlatformBackend for RestorePlatform {
        fn find_installs(&self) -> Result<Vec<DiscordInstall>, LaunchError> {
            Ok(self.installs.clone())
        }
        fn is_running(&self, channel: Option<DiscordChannel>) -> Result<bool, LaunchError> {
            Ok(channel
                .and_then(|channel| self.running.lock().unwrap().get(&channel).copied())
                .unwrap_or(false))
        }
        fn terminate(&self, channel: Option<DiscordChannel>) -> Result<(), LaunchError> {
            if let Some(channel) = channel {
                self.running.lock().unwrap().insert(channel, false);
            }
            Ok(())
        }
        fn spawn(
            &self,
            install: &DiscordInstall,
            mode: DiscordLaunchMode,
        ) -> Result<Option<u32>, LaunchError> {
            self.spawned.lock().unwrap().push((install.channel, mode));
            self.running.lock().unwrap().insert(install.channel, true);
            Ok(Some(1))
        }
    }

    #[test]
    fn restores_each_channel_once_in_normal_mode() {
        let installs = vec![
            install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe"),
            install(DiscordChannel::Ptb, "C:\\DiscordPTB\\DiscordPTB.exe"),
        ];
        let platform = RestorePlatform {
            installs,
            running: Mutex::new(HashMap::from([
                (DiscordChannel::Stable, true),
                (DiscordChannel::Ptb, true),
            ])),
            spawned: Mutex::new(Vec::new()),
        };
        let sessions = vec![
            RunningCdpSession {
                channel: DiscordChannel::Stable,
                port: 9223,
            },
            RunningCdpSession {
                channel: DiscordChannel::Stable,
                port: 9224,
            },
            RunningCdpSession {
                channel: DiscordChannel::Ptb,
                port: 9333,
            },
        ];
        let result = restore_sessions_with_backends(&sessions, &platform, &Probe(HashSet::new()));
        assert!(result.failures.is_empty());
        assert_eq!(
            *platform.spawned.lock().unwrap(),
            vec![
                (DiscordChannel::Stable, DiscordLaunchMode::Normal),
                (DiscordChannel::Ptb, DiscordLaunchMode::Normal),
            ]
        );
    }

    #[test]
    fn restore_is_a_noop_without_sessions() {
        let platform = RestorePlatform {
            installs: Vec::new(),
            running: Mutex::new(HashMap::new()),
            spawned: Mutex::new(Vec::new()),
        };
        let result = restore_sessions_with_backends(&[], &platform, &Probe(HashSet::new()));
        assert_eq!(result, RestoreResult::default());
        assert!(platform.spawned.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_channel_install_does_not_prevent_other_channels_from_restoring() {
        let platform = RestorePlatform {
            installs: vec![install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe")],
            running: Mutex::new(HashMap::from([
                (DiscordChannel::Stable, true),
                (DiscordChannel::Ptb, true),
            ])),
            spawned: Mutex::new(Vec::new()),
        };
        let sessions = vec![
            RunningCdpSession {
                channel: DiscordChannel::Stable,
                port: 9223,
            },
            RunningCdpSession {
                channel: DiscordChannel::Ptb,
                port: 9333,
            },
        ];
        let result = restore_sessions_with_backends(&sessions, &platform, &Probe(HashSet::new()));
        assert_eq!(result.restored, vec![DiscordChannel::Stable]);
        assert_eq!(result.failures.len(), 1);
        assert_eq!(result.failures[0].channel, DiscordChannel::Ptb);
    }

    #[test]
    fn reports_a_cdp_endpoint_that_remains_active_after_shutdown() {
        let platform = RestorePlatform {
            installs: vec![install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe")],
            running: Mutex::new(HashMap::from([(DiscordChannel::Stable, true)])),
            spawned: Mutex::new(Vec::new()),
        };
        let sessions = vec![RunningCdpSession {
            channel: DiscordChannel::Stable,
            port: 9223,
        }];

        let result =
            restore_sessions_with_backends(&sessions, &platform, &Probe(HashSet::from([9223])));

        assert!(result.restored.is_empty());
        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0]
            .error
            .contains("CDP endpoint on port 9223 remained active after shutdown"));
        assert!(platform.spawned.lock().unwrap().is_empty());
    }

    struct VerificationFailurePlatform {
        install: DiscordInstall,
        spawned: Mutex<bool>,
    }

    impl PlatformBackend for VerificationFailurePlatform {
        fn find_installs(&self) -> Result<Vec<DiscordInstall>, LaunchError> {
            Ok(vec![self.install.clone()])
        }

        fn is_running(&self, _channel: Option<DiscordChannel>) -> Result<bool, LaunchError> {
            if *self.spawned.lock().unwrap() {
                Err(LaunchError::UnsupportedPlatform)
            } else {
                Ok(false)
            }
        }

        fn terminate(&self, _channel: Option<DiscordChannel>) -> Result<(), LaunchError> {
            Ok(())
        }

        fn spawn(
            &self,
            _install: &DiscordInstall,
            _mode: DiscordLaunchMode,
        ) -> Result<Option<u32>, LaunchError> {
            *self.spawned.lock().unwrap() = true;
            Ok(Some(1))
        }
    }

    #[test]
    fn distinguishes_post_relaunch_verification_failure() {
        let platform = VerificationFailurePlatform {
            install: install(DiscordChannel::Stable, "C:\\Discord\\Discord.exe"),
            spawned: Mutex::new(false),
        };
        let sessions = vec![RunningCdpSession {
            channel: DiscordChannel::Stable,
            port: 9223,
        }];

        let result = restore_sessions_with_backends(&sessions, &platform, &Probe(HashSet::new()));

        assert_eq!(result.failures.len(), 1);
        assert!(result.failures[0]
            .error
            .contains("was relaunched in normal mode, but startup verification failed"));
    }

    struct FailingDiscoveryPlatform;

    impl PlatformBackend for FailingDiscoveryPlatform {
        fn find_installs(&self) -> Result<Vec<DiscordInstall>, LaunchError> {
            Err(LaunchError::UnsupportedPlatform)
        }

        fn is_running(&self, _channel: Option<DiscordChannel>) -> Result<bool, LaunchError> {
            unreachable!()
        }

        fn terminate(&self, _channel: Option<DiscordChannel>) -> Result<(), LaunchError> {
            unreachable!()
        }

        fn spawn(
            &self,
            _install: &DiscordInstall,
            _mode: DiscordLaunchMode,
        ) -> Result<Option<u32>, LaunchError> {
            unreachable!()
        }
    }

    #[test]
    fn reports_discovery_failure_for_every_affected_channel() {
        let sessions = vec![
            RunningCdpSession {
                channel: DiscordChannel::Stable,
                port: 9223,
            },
            RunningCdpSession {
                channel: DiscordChannel::Ptb,
                port: 9333,
            },
        ];

        let result = restore_sessions_with_backends(
            &sessions,
            &FailingDiscoveryPlatform,
            &Probe(HashSet::new()),
        );

        assert!(result.restored.is_empty());
        assert_eq!(result.failures.len(), 2);
        assert_eq!(result.failures[0].channel, DiscordChannel::Stable);
        assert_eq!(result.failures[1].channel, DiscordChannel::Ptb);
        assert!(result.failures.iter().all(|failure| failure.error
            == "Discord CDP launcher is only supported on Windows, macOS, and Linux."));
    }
}
