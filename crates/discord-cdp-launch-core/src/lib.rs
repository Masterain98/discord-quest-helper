mod cdp;
mod channel;
mod error;
mod launcher;
#[cfg(any(target_os = "linux", test))]
mod linux_environment;
#[cfg(target_os = "linux")]
pub use linux_environment::linux_host_command;
mod model;
mod platform;
#[doc(hidden)]
pub fn process_owns_ipv4_listener(port: u16, pid: u32) -> bool {
    #[cfg(windows)]
    return platform::windows::shutdown::port_owned_by(port, pid);
    #[cfg(target_os = "linux")]
    return processes::linux_process_owns_listener(port, pid);
    #[cfg(target_os = "macos")]
    return proxy_command_output(std::process::Command::new("/usr/sbin/lsof").args([
        "-nP",
        "-t",
        "-a",
        "-p",
        &pid.to_string(),
        &format!("-i4TCP:{port}"),
        "-sTCP:LISTEN",
    ]))
    .is_ok_and(|output| {
        output.is_some_and(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .any(|line| line.trim().parse() == Ok(pid))
        })
    });
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (port, pid);
        false
    }
}
mod processes;
mod provider;
mod runtime;
mod supervisor;
mod vesktop;

pub use cdp::{
    classify_cdp_target, detailed_probe_cdp, is_discord_auxiliary_page,
    is_discord_auxiliary_window, is_discord_target, is_transient_cdp_io_error, list_cdp_targets,
    list_cdp_targets_with_timeouts, parse_cdp_targets_http_response, probe_cdp, CdpListError,
    CdpProbe, StdCdpProbe,
};
pub use channel::{parse_discord_channel, DiscordChannel};
pub use error::LaunchError;
pub use launcher::{
    build_launch_args, find_discord_installs, is_cdp_available, is_discord_running,
    launch_discord_with_cdp, launch_with_backends, restart_discord_with_cdp,
    select_preferred_install, terminate_discord_processes, PlatformBackend,
};
pub use model::{
    CdpDiagnosticProcess, CdpDiagnosticTarget, CdpPortOwner, CdpProbeObservation, CdpProbeStatus,
    CdpRuntime, CdpRuntimeStatus, CdpTarget, CdpTargetClassification, ClientCapabilities,
    ClientInstallation, DesktopCdpSession, DesktopClientPreference, DetailedCdpProbeResult,
    DiscordInstall, DiscordLaunchMode, DiscoverySource, InstallationId, LaunchOptions,
    LaunchOutcome, LaunchResult, LaunchSelector, LaunchTarget, LinuxDesktopProxySettings,
    ProviderId, RestoreFailure, RestoreResult, RunningCdpSession, SessionOwnership,
    ValidationState, VariantId, DEFAULT_CDP_PORT,
};
pub use platform::SystemPlatform;
pub use processes::{
    cdp_diagnostic_processes, inspect_cdp_port_owner, is_client_installation_running,
    is_installation_running, list_running_desktop_cdp_sessions, list_running_discord_cdp_sessions,
    process_instance_has_exited, restore_all_discord_to_normal, restore_desktop_client_to_normal,
    running_vesktop_installs, terminate_installation_process_tree,
};
#[cfg(target_os = "linux")]
pub use provider::parse_desktop_exec_arguments;
pub use provider::{
    custom_executable_installation, discover_client_installations, installation_as_official,
    installation_as_vesktop, provider_registry, refresh_automatic_installation,
    refresh_installation_validation, same_executable_path, DesktopClientProvider,
};
pub use supervisor::ProcessSupervisor;
/// Validate discovery-provided debugger URLs without DNS, proxies, or credentials.
pub fn is_loopback_cdp_websocket(port: u16, ws_url: &str) -> bool {
    runtime::is_loopback_websocket(port, ws_url)
}
pub fn verify_cdp_target(port: u16, target: &CdpTarget) -> CdpRuntime {
    runtime::verify(
        port,
        target,
        std::time::Instant::now() + std::time::Duration::from_millis(750),
    )
}
pub use vesktop::{
    cdp_ready_matches_preference, discover_linux_vesktop_install_in,
    discover_macos_vesktop_install_in, discover_windows_vesktop_install_in, find_vesktop_install,
    is_vesktop_process_name, is_vesktop_running, parse_desktop_client_preference, vesktop_cdp_args,
    vesktop_launch_plan, VesktopInstall, VesktopLaunchPlan,
};

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub use platform::windows::{
    discover_windows_installs_in, refresh_windows_official_installation,
    windows_legacy_installation_id_matches, windows_official_installation_id,
};

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use platform::macos::discover_macos_installs_in;

#[cfg(target_os = "linux")]
#[doc(hidden)]
pub use platform::linux::{
    classify_linux_process, discover_linux_installs_in, linux_desktop_proxy_config,
    linux_desktop_proxy_settings, LinuxProcessInfo,
};

/// Run a platform settings query with bounded output and execution time.
#[cfg(unix)]
#[doc(hidden)]
pub fn proxy_command_output(
    command: &mut std::process::Command,
) -> std::io::Result<Option<Vec<u8>>> {
    use nix::poll::{poll, PollFd, PollFlags};
    use std::{
        io::{self, Read},
        os::fd::AsFd,
        process::Stdio,
        time::{Duration, Instant},
    };

    let deadline = Instant::now() + Duration::from_millis(750);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let result = (|| {
        const MAX_OUTPUT: usize = 64 * 1024;
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        let mut eof = false;
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(io::Error::other(format!(
                        "Proxy settings query exited with {status}"
                    )));
                }
                if eof {
                    return Ok(Some(bytes));
                }
            }
            if eof {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let mut descriptor = [PollFd::new(stdout.as_fd(), PollFlags::POLLIN)];
            match poll(&mut descriptor, 10u16) {
                Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => return Err(error.into()),
                Ok(_) => {}
            }
            let size = stdout.read(&mut buffer)?;
            if bytes.len() + size > MAX_OUTPUT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            bytes.extend_from_slice(&buffer[..size]);
            eof = size == 0;
        }
        Err(io::ErrorKind::TimedOut.into())
    })();
    drop(stdout);
    if result.is_err() && !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
    result
}

#[cfg(all(test, unix))]
mod proxy_command_tests {
    use super::proxy_command_output;
    use std::{
        io::ErrorKind,
        process::Command,
        time::{Duration, Instant},
    };

    #[test]
    fn reads_the_output_of_a_successful_proxy_query() {
        let output = proxy_command_output(Command::new("/bin/echo").arg("manual")).unwrap();
        assert_eq!(output.as_deref(), Some(&b"manual\n"[..]));
    }

    #[test]
    fn distinguishes_an_unavailable_command_from_a_failed_query() {
        let missing =
            proxy_command_output(&mut Command::new("/dqh-proxy-query-not-installed")).unwrap();
        assert!(missing.is_none());
        let error =
            proxy_command_output(Command::new("/bin/sh").args(["-c", "exit 1"])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Other);
    }

    #[test]
    fn times_out_a_hung_proxy_query() {
        let start = Instant::now();
        let error = proxy_command_output(Command::new("/bin/sleep").arg("30")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn inherited_stdout_does_not_keep_the_proxy_query_waiting() {
        let start = Instant::now();
        let error =
            proxy_command_output(Command::new("/bin/sh").args(["-c", "/bin/sleep 5 & exit 0"]))
                .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
