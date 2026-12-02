use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tauri::utils::{config::BundleType, platform::bundle_type};
use windows::core::{w, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows::Win32::Networking::NetworkListManager::*;
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::ApplicationInstallationAndServicing::{
    MsiEnumRelatedProductsW, MsiGetProductInfoW,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use super::{Download, Installation, Kind, Result};

const ORIGINAL_EXE: &str = "DQH_ORIGINAL_EXE";
const TRIAL_JOB: &str = "DQH_PORTABLE_TRIAL_JOB";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const WORKER: &str = "--apply-portable-update";
const RECOVERY_WORKER: &str = "--recover-portable-update";
const MAIN: &str = "discord-quest-helper.exe";
const BRIDGE: &str = "waybridge.exe";
const MARKER: &str = "portable";
const MARKER_BYTES: &[u8] = include_bytes!("../../../scripts/windows-portable.marker");
const WORK_DIRECTORY: &str = ".dqh-update";
const WORKER_EXE: &str = "apply-update.exe";
const FILES: [&str; 2] = [BRIDGE, MAIN];
const MAX_EXPANDED_FILE: u64 = 128 * 1024 * 1024;
const REPARSE_POINT: u32 = 0x400;

static ORIGINAL: OnceLock<PathBuf> = OnceLock::new();
static PORTABLE_LOCK: OnceLock<File> = OnceLock::new();
static TRIAL: OnceLock<PathBuf> = OnceLock::new();

pub(crate) fn startup() -> bool {
    let argument = env::args_os().nth(1);
    let recovery = argument.as_deref() == Some(OsStr::new(RECOVERY_WORKER));
    if recovery || argument.as_deref() == Some(OsStr::new(WORKER)) {
        if let Err(error) = run_worker(recovery) {
            eprintln!("Portable updater: {error}");
            if recovery {
                show_recovery_error();
            }
            std::process::exit(1);
        }
        return true;
    }

    let current = env::current_exe().ok();
    let inherited = env::var_os(ORIGINAL_EXE);
    env::remove_var(ORIGINAL_EXE);
    let trial = env::var_os(TRIAL_JOB).map(PathBuf::from);
    env::remove_var(TRIAL_JOB);
    let origin = if current
        .as_deref()
        .is_some_and(crate::runtime_identity::is_temporary_executable)
    {
        inherited.map(PathBuf::from)
    } else {
        current
    };
    let Some(origin) = origin
        .filter(|path| path.is_absolute())
        .and_then(|path| fs::canonicalize(path).ok())
    else {
        return trial.is_some();
    };
    let _ = ORIGINAL.set(origin.clone());
    if bundle_type().is_some() || !portable_marker(&origin) || super::key().is_err() {
        return trial.is_some();
    }
    if let Some(stage) = trial {
        if open_work_directory(&origin)
            .ok()
            .and_then(|work| recovery_job(&work).ok().flatten())
            .as_ref()
            != Some(&stage)
        {
            return true;
        }
        let _ = TRIAL.set(stage.clone());
        std::thread::spawn(move || {
            if wait_for_trial_commit(&stage).is_err() {
                std::process::exit(1);
            }
        });
        return false;
    }
    match open_work_directory(&origin).and_then(|directory| enter_portable(&directory)) {
        Ok(Some(file)) => {
            let _ = PORTABLE_LOCK.set(file);
        }
        Ok(None) => std::process::exit(0),
        Err(error)
            if origin
                .parent()
                .is_some_and(|root| root.join(WORK_DIRECTORY).join("journal").exists()) =>
        {
            eprintln!("Portable update could not be recovered: {error}");
            show_recovery_error();
            return true;
        }
        Err(_) => {}
    }
    false
}

pub(crate) fn original_exe() -> Option<&'static Path> {
    ORIGINAL.get().map(PathBuf::as_path)
}

pub(crate) fn set_launch_origin(command: &mut Command) {
    if let Some(path) = original_exe() {
        command.env(ORIGINAL_EXE, path);
    }
    if let Some(stage) = TRIAL.get() {
        command.env(TRIAL_JOB, stage);
    }
}

pub(crate) fn trial_startup() -> bool {
    TRIAL.get().is_some()
}

pub(super) fn trial_accepted() -> bool {
    PORTABLE_LOCK.get().is_some()
}

pub(super) fn fail_trial_startup() {
    if let Some(stage) = TRIAL.get() {
        if regular_file(&stage.join("committed")) {
            show_committed_startup_error();
        } else {
            let _ = File::create_new(stage.join("cancelled"));
        }
    }
}

pub(super) fn acknowledge_startup() -> io::Result<()> {
    let Some(stage) = TRIAL.get() else {
        return Ok(());
    };
    let work = stage
        .parent()
        .ok_or_else(|| io::Error::other("missing trial directory"))?;
    File::create_new(stage.join("ready"))?.sync_all()?;
    wait_for_trial_commit(stage)?;
    let lock = accept_committed_trial(work, stage)?;
    let _ = PORTABLE_LOCK.set(lock);
    Ok(())
}

fn accept_committed_trial(work: &Path, stage: &Path) -> io::Result<File> {
    let lock = open_lock(work)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match lock.try_lock_shared() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(io::Error::other(error)),
        }
    }
    // This marker only authorizes removal of transaction files. A failure
    // leaves those files on disk and the committed app can still open.
    if let Err(error) = File::create_new(stage.join("accepted")) {
        eprintln!("Could not mark portable update files for cleanup: {error}");
    }
    Ok(lock)
}

fn wait_for_trial_commit(stage: &Path) -> io::Result<()> {
    let work = stage
        .parent()
        .ok_or_else(|| io::Error::other("missing trial directory"))?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if stage.join("cancelled").exists() {
            return Err(io::Error::other("portable startup was cancelled"));
        }
        if regular_file(&stage.join("committed")) {
            return Ok(());
        }
        if Instant::now() >= deadline
            || (!work.join("journal").exists() && !regular_file(&stage.join("committed")))
        {
            return Err(io::Error::other("portable startup did not commit"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.file_attributes() & REPARSE_POINT == 0)
}

fn ordinary_directory(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && metadata.file_attributes() & REPARSE_POINT == 0)
}

fn portable_marker(exe: &Path) -> bool {
    exe.file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(MAIN))
        && exe.parent().is_some_and(|root| {
            let marker = root.join(MARKER);
            regular_file(&marker) && marker_matches(&marker)
        })
}

fn marker_matches(path: &Path) -> bool {
    let mut marker = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take(MARKER_BYTES.len() as u64 + 1)
                .read_to_end(&mut marker)
        })
        .is_ok()
        && marker == MARKER_BYTES
}

pub(super) fn installation() -> Option<Installation> {
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let path = original_exe()?.to_owned();
    let kind = match bundle_type() {
        Some(BundleType::Msi) if msi_directory(&path).is_some() => Kind::Msi,
        None if portable_marker(&path)
            && PORTABLE_LOCK.get().is_some()
            && regular_file(&path)
            && regular_file(&path.parent()?.join(BRIDGE))
            && super::writable_parent(&path) =>
        {
            Kind::Portable
        }
        _ => return None,
    };
    Some(Installation { kind, path })
}

pub(super) fn msi_directory(exe: &Path) -> Option<OsString> {
    // Tauri WiX derives this UpgradeCode from the public product name and x64.
    let upgrade_code = w!("{3BA01C99-BAC6-5EAC-A7CF-3A86E5778A94}");
    for index in 0.. {
        let mut product = [0; 39];
        let result = unsafe {
            MsiEnumRelatedProductsW(upgrade_code, None, index, PWSTR(product.as_mut_ptr()))
        };
        if result != 0 {
            break;
        }
        let mut location = vec![0; 32768];
        let mut length = location.len() as u32;
        let result = unsafe {
            MsiGetProductInfoW(
                PCWSTR(product.as_ptr()),
                w!("InstallLocation"),
                Some(PWSTR(location.as_mut_ptr())),
                Some(&mut length),
            )
        };
        if result == 0 && length != 0 {
            let directory = OsString::from_wide(&location[..length as usize]);
            if Path::new(&directory)
                .join(MAIN)
                .canonicalize()
                .is_ok_and(|path| path == exe)
            {
                // Remove the trailing separator to keep the MSI property quote unambiguous.
                return Some(
                    Path::new(&directory)
                        .components()
                        .collect::<PathBuf>()
                        .into_os_string(),
                );
            }
        }
    }
    None
}

pub(super) fn network_metered() -> Option<bool> {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if initialized.is_err() && initialized != windows::Win32::Foundation::RPC_E_CHANGED_MODE {
        return None;
    }
    let metered = (|| {
        let manager: INetworkCostManager =
            unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) }.ok()?;
        let mut cost = 0;
        unsafe { manager.GetCost(&mut cost, std::ptr::null()) }.ok()?;
        metered_cost(cost)
    })();
    if initialized.is_ok() {
        unsafe { CoUninitialize() };
    }
    metered
}

fn metered_cost(cost: u32) -> Option<bool> {
    let metered = NLM_CONNECTION_COST_FIXED.0
        | NLM_CONNECTION_COST_VARIABLE.0
        | NLM_CONNECTION_COST_OVERDATALIMIT.0
        | NLM_CONNECTION_COST_ROAMING.0
        | NLM_CONNECTION_COST_APPROACHINGDATALIMIT.0;
    if cost & metered as u32 != 0 {
        Some(true)
    } else if cost & NLM_CONNECTION_COST_UNRESTRICTED.0 as u32 != 0 {
        Some(false)
    } else {
        None
    }
}

fn open_work_directory(exe: &Path) -> io::Result<PathBuf> {
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing installation path"))?
        .join(WORK_DIRECTORY);
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    if !ordinary_directory(&directory) {
        return Err(io::Error::other("invalid update directory"));
    }
    Ok(directory)
}

fn open_lock(directory: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(REPARSE_POINT_OPEN)
        .open(directory.join("lock"))
}

const REPARSE_POINT_OPEN: u32 = 0x0020_0000;

fn enter_portable(directory: &Path) -> io::Result<Option<File>> {
    let lock = open_lock(directory)?;
    if lock.try_lock().is_ok() {
        collect_finished_jobs(directory);
        lock.unlock()?;
    }
    lock.lock_shared()?;
    if directory.join("journal").exists() {
        let stage = tempfile::Builder::new()
            .prefix("job-")
            .tempdir_in(directory)?;
        let pipe = spawn_worker(stage, RECOVERY_WORKER)?;
        // The running bootstrap executable may itself need to be restored.
        std::mem::forget(pipe);
        return Ok(None);
    }
    Ok(Some(lock))
}

pub(super) fn previous_error(exe: &Path) -> bool {
    let Some(root) = exe.parent() else {
        return false;
    };
    let directory = root.join(WORK_DIRECTORY);
    ordinary_directory(&directory) && fs::remove_file(directory.join("failed")).is_ok()
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let from = wide(from.as_os_str());
    let to = wide(to.as_os_str());
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        let result = unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error)
                if [
                    ERROR_ACCESS_DENIED,
                    ERROR_SHARING_VIOLATION,
                    ERROR_LOCK_VIOLATION,
                ]
                .iter()
                .any(|code| error.code() == HRESULT::from_win32(code.0))
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(error) => return Err(io::Error::other(error)),
        }
    }
}

fn copy_synced(from: &Path, to: &Path) -> io::Result<()> {
    let mut input = File::open(from)?;
    let mut output = File::options().write(true).create_new(true).open(to)?;
    io::copy(&mut input, &mut output)?;
    output.sync_all()
}

fn fingerprint(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut BufReader::new(File::open(path)?), &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Request {
    download: Download,
    original_hash: String,
}

pub(super) fn start_worker(download: &Download, exe: &Path, archive: &Path) -> Result<ChildStdin> {
    start_worker_inner(download, exe, archive).map_err(|error| {
        eprintln!("Could not start the portable updater: {error}");
        "portable_install"
    })
}

fn start_worker_inner(download: &Download, exe: &Path, archive: &Path) -> io::Result<ChildStdin> {
    let work = open_work_directory(exe)?;
    let stage = tempfile::Builder::new().prefix("job-").tempdir_in(work)?;
    let request = Request {
        download: download.clone(),
        original_hash: fingerprint(exe)?,
    };
    copy_synced(archive, &stage.path().join("package.zip"))?;
    let mut file = File::create_new(stage.path().join("request.json"))?;
    serde_json::to_writer(&mut file, &request)?;
    file.sync_all()?;
    spawn_worker(stage, WORKER)
}

fn spawn_worker(stage: tempfile::TempDir, action: &str) -> io::Result<ChildStdin> {
    copy_synced(&env::current_exe()?, &stage.path().join(WORKER_EXE))?;
    let mut child = Command::new(stage.path().join(WORKER_EXE))
        .arg(action)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing updater pipe"))?;
    pipe.write_all(b"1")?;
    let _ = stage.keep();
    Ok(pipe)
}

fn job_name(name: &str) -> bool {
    name.strip_prefix("job-").is_some_and(|id| {
        !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn collect_finished_jobs(work: &Path) {
    let Ok(entries) = fs::read_dir(work) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_name().to_str().is_some_and(job_name)
            && ordinary_directory(&path)
            && regular_file(&path.join("finished"))
            && (!path.join("committed").exists() || path.join("accepted").exists())
            && fs::remove_file(path.join(WORKER_EXE)).is_ok()
        {
            for name in ["finished", "ready", "accepted", "committed", "cancelled"] {
                let _ = fs::remove_file(path.join(name));
            }
            let _ = fs::remove_dir(path);
        }
    }
}

fn targets(exe: &Path) -> io::Result<[PathBuf; 2]> {
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing installation path"))?;
    Ok([directory.join(BRIDGE), exe.to_owned()])
}

fn recovery_job(work: &Path) -> io::Result<Option<PathBuf>> {
    let path = work.join("journal");
    match File::open(&path) {
        Ok(file) => {
            let mut name = String::new();
            file.take(64).read_to_string(&mut name)?;
            let stage = work.join(&name);
            if !regular_file(&path) || !job_name(&name) || !ordinary_directory(&stage) {
                return Err(io::Error::other("invalid portable update journal"));
            }
            Ok(Some(stage))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn recover(work: &Path, exe: &Path) -> io::Result<()> {
    if let Some(stage) = recovery_job(work)? {
        let targets = targets(exe)?;
        let mut restore = Vec::new();
        // Restore the main file first. A mapped main executable must not leave
        // a running new version paired with the restored old bridge.
        for (name, destination) in FILES.iter().zip(targets).rev() {
            let backup = stage.join(format!("{name}.previous"));
            if !regular_file(&backup) {
                return Err(io::Error::other("portable update backup is missing"));
            }
            if regular_file(&destination) && fingerprint(&destination)? == fingerprint(&backup)? {
                continue;
            }
            let mut staged = tempfile::NamedTempFile::new_in(&stage)?;
            io::copy(&mut File::open(backup)?, &mut staged)?;
            staged.as_file().sync_all()?;
            restore.push((staged.into_temp_path(), destination));
        }
        let compensate_main = if restore.len() == 2 && regular_file(exe) {
            let mut current = tempfile::NamedTempFile::new_in(&stage)?;
            io::copy(&mut File::open(exe)?, &mut current)?;
            current.as_file().sync_all()?;
            Some(current.into_temp_path())
        } else {
            None
        };
        for (index, (staged, destination)) in restore.iter().enumerate() {
            if let Err(error) = replace(staged, destination) {
                if index == 1 {
                    if let Some(current) = compensate_main {
                        replace(&current, exe)?;
                    }
                }
                return Err(error);
            }
        }
        fs::remove_file(work.join("journal"))?;
    }
    Ok(())
}

fn unpack(stage: &Path, request: &Request) -> io::Result<()> {
    let package = stage.join("package.zip");
    // Deny writes and deletion while both verification and extraction read the package.
    let file = File::options().read(true).share_mode(1).open(&package)?;
    super::verify_file(&request.download, &package).map_err(io::Error::other)?;
    let mut zip = zip::ZipArchive::new(file)?;
    if zip.len() != 3 {
        return Err(io::Error::other("unexpected portable archive entries"));
    }
    let mut marker = Vec::new();
    zip.by_name(MARKER)?
        .take(MARKER_BYTES.len() as u64 + 1)
        .read_to_end(&mut marker)?;
    if marker != MARKER_BYTES {
        return Err(io::Error::other("invalid portable archive marker"));
    }
    for name in FILES {
        let mut entry = zip.by_name(name)?;
        let size = entry.size();
        if !entry.is_file() || !(2..=MAX_EXPANDED_FILE).contains(&size) {
            return Err(io::Error::other("invalid portable executable entry"));
        }
        let mut magic = [0u8; 2];
        entry.read_exact(&mut magic)?;
        if &magic != b"MZ" {
            return Err(io::Error::other("invalid portable executable"));
        }
        let mut file = File::create_new(stage.join(format!("{name}.next")))?;
        file.write_all(&magic)?;
        if io::copy(&mut entry.take(size - 1), &mut file)? != size - 2 {
            return Err(io::Error::other("incorrect portable executable size"));
        }
        file.sync_all()?;
    }
    Ok(())
}

fn relaunch(exe: &Path, trial: Option<&Path>) -> io::Result<Child> {
    let mut command = Command::new(exe);
    command.current_dir(
        exe.parent()
            .ok_or_else(|| io::Error::other("missing installation path"))?,
    );
    if let Some(stage) = trial {
        command.env(TRIAL_JOB, stage);
    }
    command.spawn()
}

fn confirm_trial_startup(work: &Path, stage: &Path, exe: &Path) -> io::Result<()> {
    let mut child = relaunch(exe, Some(stage))?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let result = (|| {
        loop {
            // The bootstrap exits successfully after spawning the temporary
            // runtime. Only the runtime can acknowledge a mounted UI.
            if stage.join("cancelled").exists()
                || child.try_wait()?.is_some_and(|status| !status.success())
                || Instant::now() >= deadline
            {
                return Err(io::Error::other("the updated app did not finish starting"));
            }
            if regular_file(&stage.join("ready")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        replace(&work.join("journal"), &stage.join("committed"))
    })();
    if result.is_err() {
        let _ = File::create_new(stage.join("cancelled"));
        // Reap only the bootstrap we started. The temporary runtime watches
        // the transaction itself and never maps the installed executable.
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    result
}

fn lock_work(work: &Path) -> io::Result<File> {
    let lock = open_lock(work)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Err(error) = lock.try_lock() {
        if Instant::now() >= deadline {
            return Err(io::Error::other(error.to_string()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(lock)
}

fn apply(work: &Path, stage: &Path, exe: &Path) -> io::Result<()> {
    let _lock = lock_work(work)?;
    if recovery_job(work)?.is_some() {
        return Err(io::Error::other(
            "an earlier portable update needs recovery",
        ));
    }
    let request: Request =
        serde_json::from_reader(File::open(stage.join("request.json"))?.take(1024 * 1024))?;
    request
        .download
        .validate(Kind::Portable, true)
        .map_err(io::Error::other)?;
    if !portable_marker(exe) || !regular_file(exe) || fingerprint(exe)? != request.original_hash {
        return Err(io::Error::other("portable installation changed"));
    }
    unpack(stage, &request)?;
    let targets = targets(exe)?;
    for (name, destination) in FILES.iter().zip(&targets) {
        if !regular_file(destination) {
            return Err(io::Error::other(
                "portable executable is missing or redirected",
            ));
        }
        copy_synced(destination, &stage.join(format!("{name}.previous")))?;
    }
    let mut journal = tempfile::NamedTempFile::new_in(work)?;
    journal.write_all(
        stage
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| io::Error::other("invalid portable job"))?
            .as_bytes(),
    )?;
    journal.as_file().sync_all()?;
    journal.persist_noclobber(work.join("journal"))?;
    let result = (|| {
        for (name, destination) in FILES.iter().zip(targets) {
            replace(&stage.join(format!("{name}.next")), &destination)?;
        }
        confirm_trial_startup(work, stage, exe)
    })();
    if result.is_err() {
        recover(work, exe)?;
    }
    result
}

fn run_worker(recovery: bool) -> io::Result<()> {
    let here = env::current_exe()?.canonicalize()?;
    let stage = here
        .parent()
        .filter(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(job_name)
        })
        .ok_or_else(|| io::Error::other("invalid portable worker location"))?;
    let work = stage
        .parent()
        .filter(|path| path.file_name() == Some(OsStr::new(WORK_DIRECTORY)))
        .ok_or_else(|| io::Error::other("invalid portable worker location"))?;
    let exe = work
        .parent()
        .ok_or_else(|| io::Error::other("invalid portable worker location"))?
        .join(MAIN);
    if here.file_name() != Some(OsStr::new(WORKER_EXE))
        || !ordinary_directory(stage)
        || !ordinary_directory(work)
    {
        return Err(io::Error::other("invalid portable worker location"));
    }
    let mut approval = [0; 1];
    let mut pipe = io::stdin().lock();
    pipe.read_exact(&mut approval)?;
    if &approval != b"1" || pipe.read(&mut approval)? != 0 {
        return Err(io::Error::other("incorrect updater handoff"));
    }
    let result = if recovery {
        (|| {
            let _lock = lock_work(work)?;
            let previous = recovery_job(work)?;
            recover(work, &exe)?;
            if let Some(previous) = previous {
                finish_job(&previous);
            }
            relaunch(&exe, None).map(|_| ())
        })()
    } else {
        apply(work, stage, &exe)
    };
    if result.is_err() {
        let _ = File::create_new(work.join("failed"));
        if !recovery && !work.join("journal").exists() {
            let _ = relaunch(&exe, None);
        }
    }
    // Keep the transaction files for startup recovery when the journal remains.
    if !work.join("journal").exists() {
        finish_job(stage);
    }
    result
}

fn finish_job(stage: &Path) {
    for name in [
        "request.json",
        "package.zip",
        "waybridge.exe.previous",
        "discord-quest-helper.exe.previous",
        "waybridge.exe.next",
        "discord-quest-helper.exe.next",
    ] {
        let _ = fs::remove_file(stage.join(name));
    }
    // A later bootstrap removes the worker once Windows releases its image.
    let _ = File::create_new(stage.join("finished"));
}

fn show_recovery_error() {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        MessageBoxW(None, w!("The interrupted update could not be restored. Close any other copies and reopen the app. The update backups are in .dqh-update."),
            w!("Discord Quest Helper"), MB_OK | MB_ICONERROR);
    }
}

pub(super) fn show_committed_startup_error() {
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };
    unsafe {
        MessageBoxW(None, w!("The update was installed, but the app could not open its window. Reopen Discord Quest Helper from its usual location."),
            w!("Discord Quest Helper"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_trial_can_open_when_the_housekeeping_marker_cannot_be_written() {
        let temp = tempfile::tempdir().unwrap();
        let root = open_work_directory(&temp.path().join(MAIN)).unwrap();
        let stage = root.join("job-marker");
        fs::create_dir(&stage).unwrap();
        fs::create_dir(stage.join("accepted")).unwrap();
        let _shared = accept_committed_trial(&root, &stage).unwrap();
        assert!(open_lock(&root).unwrap().try_lock().is_err());
    }

    #[test]
    fn metered_flags_allow_an_unknown_or_unrestricted_connection() {
        assert_eq!(metered_cost(0), None);
        assert_eq!(
            metered_cost(NLM_CONNECTION_COST_UNRESTRICTED.0 as u32),
            Some(false)
        );
        assert_eq!(metered_cost(NLM_CONNECTION_COST_FIXED.0 as u32), Some(true));
        assert_eq!(
            metered_cost(NLM_CONNECTION_COST_ROAMING.0 as u32 | 1),
            Some(true)
        );
    }

    #[test]
    fn recovery_restores_both_executables_from_the_same_job() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join(MAIN);
        let root = open_work_directory(&exe).unwrap();
        let job = root.join("job-123");
        fs::create_dir(&job).unwrap();
        fs::write(root.join("journal"), "job-123").unwrap();
        fs::write(&exe, b"old main").unwrap();
        fs::write(temp.path().join(BRIDGE), b"new bridge").unwrap();
        fs::write(job.join(format!("{MAIN}.previous")), b"old main").unwrap();
        fs::write(job.join(format!("{BRIDGE}.previous")), b"old bridge").unwrap();
        recover(&root, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"old main");
        assert_eq!(fs::read(temp.path().join(BRIDGE)).unwrap(), b"old bridge");
        assert!(!root.join("journal").exists());
    }

    #[test]
    fn recovery_does_not_replace_a_locked_file_with_identical_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join(MAIN);
        let root = open_work_directory(&exe).unwrap();
        let job = root.join("job-locked");
        fs::create_dir(&job).unwrap();
        fs::write(root.join("journal"), "job-locked").unwrap();
        let sidecar = temp.path().join(BRIDGE);
        fs::write(&exe, b"old main").unwrap();
        fs::write(&sidecar, b"old bridge").unwrap();
        fs::write(job.join(format!("{MAIN}.previous")), b"old main").unwrap();
        fs::write(job.join(format!("{BRIDGE}.previous")), b"old bridge").unwrap();
        let _hold = File::options()
            .read(true)
            .share_mode(1)
            .open(sidecar)
            .unwrap();
        recover(&root, &exe).unwrap();
        assert!(!root.join("journal").exists());
    }

    #[test]
    fn recovery_preserves_the_new_pair_if_either_replacement_is_blocked() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join(MAIN);
        let bridge = temp.path().join(BRIDGE);
        let root = open_work_directory(&exe).unwrap();
        let job = root.join("job-lockedpair");
        fs::create_dir(&job).unwrap();
        fs::write(root.join("journal"), "job-lockedpair").unwrap();
        fs::write(&exe, b"new main").unwrap();
        fs::write(&bridge, b"new bridge").unwrap();
        fs::write(job.join(format!("{MAIN}.previous")), b"old main").unwrap();
        fs::write(job.join(format!("{BRIDGE}.previous")), b"old bridge").unwrap();
        for path in [&exe, &bridge] {
            let _hold = File::options().read(true).share_mode(1).open(path).unwrap();
            assert!(recover(&root, &exe).is_err());
            assert_eq!(fs::read(&exe).unwrap(), b"new main");
            assert_eq!(fs::read(&bridge).unwrap(), b"new bridge");
            assert!(root.join("journal").exists());
        }
        recover(&root, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"old main");
        assert_eq!(fs::read(&bridge).unwrap(), b"old bridge");
    }
}
