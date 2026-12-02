use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::prelude::*;
use minisign_verify::{PublicKey, Signature};
use semver::{Prerelease, Version};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_updater::UpdaterExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;
use url::Url;

#[cfg(windows)]
pub(crate) mod windows;

const REPOSITORY: &str = "Masterain98/discord-quest-helper";
const PUBLIC_KEY: Option<&str> = option_env!("DQH_UPDATE_PUBLIC_KEY");
const MAX_PACKAGE_SIZE: u64 = 512 * 1024 * 1024;
const CURRENT_RELEASE: &str = include_str!("../../public/version.txt");
const UPDATE_PROGRESS: &str = "app-update-progress";

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Msi,
    Portable,
    MacApp,
    AppImage,
}

impl Kind {
    fn asset(self, tag: &str) -> String {
        match self {
            Self::Msi => format!("discord-quest-helper-Windows-x64-{tag}-setup.msi"),
            Self::Portable => format!("discord-quest-helper-Windows-x64-{tag}-portable.zip"),
            Self::MacApp => format!("discord-quest-helper-MacOS-arm64-{tag}.app.tar.gz"),
            Self::AppImage => format!("discord-quest-helper-Linux-x86_64-{tag}.AppImage"),
        }
    }
}

struct Installation {
    kind: Kind,
    path: PathBuf,
}

#[derive(Clone, Deserialize, Serialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default, skip_serializing)]
    draft: bool,
    #[serde(default, skip_serializing)]
    assets: Vec<Asset>,
}

impl Release {
    fn page(&self) -> String {
        format!(
            "https://github.com/{REPOSITORY}/releases/tag/{}",
            self.tag_name
        )
    }
}

#[derive(Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct Download {
    kind: Kind,
    release: Release,
    size: u64,
    signature: String,
}

impl Download {
    fn filename(&self) -> String {
        self.kind.asset(&self.release.tag_name)
    }

    fn url(&self) -> String {
        asset_url(&self.release.tag_name, &self.filename())
    }

    fn validate(&self, kind: Kind, prerelease: bool) -> Result<()> {
        if self.kind != kind
            || !is_newer(&self.release, prerelease)
            || !(1..=MAX_PACKAGE_SIZE).contains(&self.size)
        {
            return Err("invalid_package");
        }
        Ok(())
    }
}

struct Cache {
    directory: PathBuf,
    _lock: File,
}

impl Cache {
    fn open(app: &AppHandle, installation: &Installation) -> Result<Self> {
        use sha2::{Digest, Sha256};

        let id = Sha256::digest(installation.path.as_os_str().as_encoded_bytes());
        let directory = app
            .path()
            .app_cache_dir()
            .map_err(|_| "cache")?
            .join("updates")
            .join(format!("{id:x}"));
        fs::create_dir_all(&directory).map_err(|_| "cache")?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("lock"))
            .map_err(|_| "cache")?;
        lock.try_lock().map_err(|_| "busy")?;
        Ok(Self {
            directory,
            _lock: lock,
        })
    }

    fn read(&self, kind: Kind, prerelease: bool) -> Option<Download> {
        let metadata = File::open(self.directory.join("ready.json")).ok()?;
        let cached: Download = serde_json::from_reader(metadata.take(1024 * 1024)).ok()?;
        cached.validate(kind, prerelease).ok()?;
        verify_file(&cached, &self.package(&cached)).ok()?;
        Some(cached)
    }

    fn package(&self, download: &Download) -> PathBuf {
        self.directory.join(download.filename())
    }

    fn keep(&self, download: &Download, temporary: tempfile::TempPath) -> Result<()> {
        let metadata = tempfile::NamedTempFile::new_in(&self.directory).map_err(|_| "cache")?;
        serde_json::to_writer(metadata.as_file(), download).map_err(|_| "cache")?;
        metadata.as_file().sync_all().map_err(|_| "cache")?;
        temporary
            .persist(self.package(download))
            .map_err(|_| "cache")?;
        metadata
            .persist(self.directory.join("ready.json"))
            .map_err(|_| "cache")?;
        self.prune(Some(download));
        Ok(())
    }

    fn prune(&self, kept: Option<&Download>) {
        let kept = kept.map(Download::filename);
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name.starts_with("discord-quest-helper-") && Some(name.as_ref()) != kept.as_deref())
                || name.starts_with("download-")
                || (name == "ready.json" && kept.is_none())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Updates(Mutex<Pending>);

#[derive(Default)]
struct Pending {
    release: Option<Release>,
    ready: Option<Download>,
    candidate: Option<(Kind, u64)>,
    prerelease: bool,
    auto_download: bool,
    auto_download_on_metered: bool,
    error: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    current_version: &'static str,
    release: Option<Release>,
    page: Option<String>,
    size: Option<u64>,
    ready: bool,
    can_download: bool,
    auto_download: bool,
    metered: Option<bool>,
    error: Option<&'static str>,
}

impl Pending {
    fn allows_auto_download(&self, metered: Option<bool>) -> bool {
        // Keep the user's automatic-download preference when this platform
        // cannot report a connection cost.
        self.auto_download && (metered != Some(true) || self.auto_download_on_metered)
    }

    fn snapshot(&self) -> Snapshot {
        let metered = self.candidate.and_then(|_| network_metered());
        Snapshot {
            current_version: CURRENT_RELEASE.trim(),
            release: self.release.clone(),
            page: self.release.as_ref().map(Release::page),
            size: self.candidate.map(|(_, size)| size),
            ready: self.ready.is_some(),
            can_download: self.candidate.is_some(),
            auto_download: self.candidate.is_some()
                && self.allows_auto_download(metered)
                && self.ready.is_none(),
            metered,
            error: self.error,
        }
    }
}

fn normalized_version(tag: &str) -> Option<Version> {
    let mut version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    if !version.build.is_empty() {
        return None;
    }
    if !version.pre.is_empty() {
        let rc = version.pre.as_str().strip_prefix("rc")?;
        if rc.is_empty() || !rc.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        version.pre = Prerelease::new(&format!("rc.{}", rc.parse::<u64>().ok()?)).ok()?;
    }
    Some(version)
}

fn is_newer(release: &Release, prerelease: bool) -> bool {
    let Some(candidate) = normalized_version(&release.tag_name) else {
        return false;
    };
    let Some(current) = normalized_version(CURRENT_RELEASE.trim()) else {
        return false;
    };
    !release.draft
        && (prerelease || (!release.prerelease && candidate.pre.is_empty()))
        && candidate > current
}

fn asset_url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{name}")
}

fn key() -> Result<PublicKey> {
    let encoded = PUBLIC_KEY.ok_or("manual")?.trim();
    let decoded = BASE64_STANDARD.decode(encoded).map_err(|_| "signature")?;
    PublicKey::decode(std::str::from_utf8(&decoded).map_err(|_| "signature")?)
        .map_err(|_| "signature")
}

fn verify_file(download: &Download, path: &Path) -> Result<()> {
    let key = key()?;
    let signature_bytes = BASE64_STANDARD
        .decode(download.signature.trim())
        .map_err(|_| "signature")?;
    let signature =
        Signature::decode(std::str::from_utf8(&signature_bytes).map_err(|_| "signature")?)
            .map_err(|_| "signature")?;
    let file = File::open(path).map_err(|_| "cache")?;
    if file.metadata().map_err(|_| "cache")?.len() != download.size {
        return Err("invalid_package");
    }
    let mut verifier = key.verify_stream(&signature).map_err(|_| "signature")?;
    let mut file = io::BufReader::with_capacity(64 * 1024, file.take(download.size + 1));
    loop {
        use std::io::BufRead;

        let chunk = file.fill_buf().map_err(|_| "cache")?;
        if chunk.is_empty() {
            break;
        }
        verifier.update(chunk);
        let count = chunk.len();
        file.consume(count);
    }
    verifier.finalize().map_err(|_| "signature")?;
    let version = download
        .release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&download.release.tag_name);
    let expected_version = format!("version:{version}");
    let expected_file = format!("file:{}", download.filename());
    let mut comment = signature.trusted_comment().split('\t');
    if !comment
        .next()
        .is_some_and(|part| part.starts_with("timestamp:"))
        || comment.next() != Some(expected_file.as_str())
        || comment.next() != Some(expected_version.as_str())
        || comment.next().is_some()
    {
        return Err("signature");
    }
    Ok(())
}

fn installation() -> Option<Installation> {
    if cfg!(debug_assertions) || key().is_err() {
        return None;
    }

    #[cfg(windows)]
    return windows::installation();

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        use tauri::utils::{config::BundleType, platform::bundle_type};
        if !matches!(bundle_type(), Some(BundleType::AppImage)) {
            return None;
        }
        let path = fs::canonicalize(std::env::var_os("APPIMAGE")?).ok()?;
        let mut header = [0; 11];
        File::open(&path).ok()?.read_exact(&mut header).ok()?;
        if &header[..4] != b"\x7fELF" || &header[8..11] != b"AI\x02" {
            return None;
        }
        writable_parent(&path).then_some(Installation {
            kind: Kind::AppImage,
            path,
        })
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let path = tauri::utils::platform::current_exe().ok()?;
        let bundle = tauri_plugin_updater::extract_path_from_executable(&path).ok()?;
        let path_text = bundle.to_str()?;
        if bundle.extension()?.to_str()? != "app"
            || path_text.contains("/AppTranslocation/")
            || !writable_parent(&bundle)
        {
            return None;
        }
        Some(Installation {
            kind: Kind::MacApp,
            path,
        })
    }

    #[cfg(not(any(
        windows,
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    None
}

fn writable_parent(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| path.exists() && tempfile::tempfile_in(parent).is_ok())
}

fn network_metered() -> Option<bool> {
    #[cfg(windows)]
    return windows::network_metered();
    #[cfg(not(windows))]
    None
}

async fn get_asset(url: &str) -> Result<reqwest::Response> {
    static CLIENT: crate::network::HttpClient = crate::network::HttpClient::new();
    let mut url = Url::parse(url).map_err(|_| "download")?;
    for _ in 0..5 {
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || !matches!(
                url.host_str(),
                Some(
                    "github.com"
                        | "release-assets.githubusercontent.com"
                        | "objects.githubusercontent.com"
                        | "github-releases.githubusercontent.com"
                )
            )
        {
            return Err("download");
        }
        let client = CLIENT
            .get(url.as_str(), |builder| {
                builder
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(Duration::from_secs(15))
                    .read_timeout(Duration::from_secs(45))
                    .timeout(Duration::from_secs(30 * 60))
                    .user_agent("Discord-Quest-Helper")
            })
            .await?;
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|_| "download")?;
        if response.status().is_redirection() {
            let target = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or("download")?;
            url = url.join(target).map_err(|_| "download")?;
        } else if response.status() == reqwest::StatusCode::OK {
            return Ok(response);
        } else {
            return Err("download");
        }
    }
    Err("download")
}

fn candidate(release: &Release, kind: Kind) -> Option<(Kind, u64)> {
    let name = kind.asset(&release.tag_name);
    let size = release.assets.iter().find(|asset| asset.name == name)?.size;
    let signature_name = format!("{name}.sig");
    release
        .assets
        .iter()
        .any(|asset| asset.name == signature_name && (1..=8192).contains(&asset.size))
        .then_some(())?;
    (1..=MAX_PACKAGE_SIZE)
        .contains(&size)
        .then_some((kind, size))
}

#[tauri::command]
pub(crate) async fn current_app_release(_app: AppHandle) -> Result<&'static str> {
    #[cfg(windows)]
    if windows::trial_startup() {
        static STARTUP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _startup = STARTUP.lock().await;
        if windows::trial_accepted() {
            return Ok(CURRENT_RELEASE.trim());
        }
        let opened = async {
            let window = _app.get_webview_window("main").ok_or("portable_install")?;
            window.show().map_err(|_| "portable_install")?;
            if !window.is_visible().map_err(|_| "portable_install")? {
                return Err("portable_install");
            }
            tauri::async_runtime::spawn_blocking(windows::acknowledge_startup)
                .await
                .map_err(|_| "portable_install")?
                .map_err(|_| "portable_install")
        }
        .await;
        if opened.is_err() {
            let _ = tauri::async_runtime::spawn_blocking(windows::fail_trial_startup).await;
            _app.exit(1);
        }
        opened?;
    }
    Ok(CURRENT_RELEASE.trim())
}

#[tauri::command]
pub(crate) async fn check_app_update(
    app: AppHandle,
    updates: State<'_, Updates>,
    prerelease: bool,
    auto_download: bool,
    auto_download_on_metered: bool,
) -> Result<Snapshot> {
    let mut pending = updates.0.try_lock().map_err(|_| "busy")?;
    let install = installation();
    let cache = install
        .as_ref()
        .and_then(|install| Cache::open(&app, install).ok());
    let cached = cache
        .as_ref()
        .zip(install.as_ref())
        .and_then(|(cache, install)| cache.read(install.kind, prerelease));
    *pending = Pending {
        prerelease,
        auto_download,
        auto_download_on_metered,
        ready: cached,
        ..Pending::default()
    };
    if let Some((release, kind, size)) = pending
        .ready
        .as_ref()
        .map(|ready| (ready.release.clone(), ready.kind, ready.size))
    {
        pending.release = Some(release);
        pending.candidate = Some((kind, size));
    } else if let Some(cache) = &cache {
        cache.prune(None);
    }

    let releases = crate::network::fetch_github_releases(prerelease)
        .await
        .and_then(|value| {
            if value.is_array() {
                serde_json::from_value(value).map_err(|_| "check")
            } else {
                serde_json::from_value(value)
                    .map(|release| vec![release])
                    .map_err(|_| "check")
            }
        });
    match releases {
        Ok(releases) => {
            let release = releases
                .into_iter()
                .filter(|release| is_newer(release, prerelease))
                .max_by_key(|release| normalized_version(&release.tag_name));
            if let Some(release) = release {
                let ready_matches = pending
                    .ready
                    .as_ref()
                    .is_some_and(|ready| ready.release.tag_name == release.tag_name);
                if !ready_matches {
                    pending.ready = None;
                }
                pending.candidate = install
                    .as_ref()
                    .and_then(|install| candidate(&release, install.kind));
                pending.release = Some(release);
                if let Some(ready) = &pending.ready {
                    pending.candidate = Some((ready.kind, ready.size));
                }
            }
        }
        Err(error) => pending.error = Some(error),
    }
    #[cfg(windows)]
    if install.as_ref().is_some_and(|install| {
        install.kind == Kind::Portable && windows::previous_error(&install.path)
    }) {
        pending.error = Some("portable_install");
    }
    Ok(pending.snapshot())
}

async fn fetch_signature(download: &Download) -> Result<String> {
    let mut response = get_asset(&format!("{}.sig", download.url())).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "download")? {
        if bytes.len() + chunk.len() > 8192 {
            return Err("signature");
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "signature")
}

#[derive(Clone, Serialize)]
struct Progress {
    version: String,
    bytes: u64,
    total: u64,
}

async fn download_package(app: &AppHandle, cache: &Cache, download: &Download) -> Result<()> {
    let mut response = get_asset(&download.url()).await?;
    if response
        .content_length()
        .is_some_and(|size| size != download.size)
    {
        return Err("invalid_package");
    }
    let temp = tempfile::Builder::new()
        .prefix("download-")
        .tempfile_in(&cache.directory)
        .map_err(|_| "cache")?;
    let (file, path) = temp.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut bytes = 0;
    let mut last_progress = std::time::Instant::now();
    while let Some(chunk) = response.chunk().await.map_err(|_| "download")? {
        bytes += chunk.len() as u64;
        if bytes > download.size {
            return Err("invalid_package");
        }
        file.write_all(&chunk).await.map_err(|_| "cache")?;
        if bytes == download.size || last_progress.elapsed() >= Duration::from_millis(150) {
            let _ = app.emit(
                UPDATE_PROGRESS,
                Progress {
                    version: download.release.tag_name.clone(),
                    bytes,
                    total: download.size,
                },
            );
            last_progress = std::time::Instant::now();
        }
    }
    file.sync_all().await.map_err(|_| "cache")?;
    drop(file);
    let checking = download.clone();
    let path = tauri::async_runtime::spawn_blocking(move || -> Result<tempfile::TempPath> {
        verify_file(&checking, &path)?;
        Ok(path)
    })
    .await
    .map_err(|_| "signature")??;
    cache.keep(download, path)
}

#[tauri::command]
pub(crate) async fn download_app_update(
    app: AppHandle,
    updates: State<'_, Updates>,
    version: String,
    manual: bool,
) -> Result<Snapshot> {
    let mut pending = updates.0.try_lock().map_err(|_| "busy")?;
    if !manual && !pending.allows_auto_download(network_metered()) {
        return Ok(pending.snapshot());
    }
    let release = pending
        .release
        .as_ref()
        .filter(|release| release.tag_name == version)
        .cloned()
        .ok_or("stale")?;
    let (kind, size) = pending.candidate.ok_or("manual")?;
    let install = installation()
        .filter(|install| install.kind == kind)
        .ok_or("manual")?;
    let cache = Cache::open(&app, &install)?;
    if let Some(cached) = cache
        .read(kind, pending.prerelease)
        .filter(|cached| cached.release.tag_name == version)
    {
        pending.ready = Some(cached);
        return Ok(pending.snapshot());
    }
    let mut download = Download {
        kind,
        release,
        size,
        signature: String::new(),
    };
    download.validate(kind, pending.prerelease)?;
    download.signature = fetch_signature(&download).await?;
    download_package(&app, &cache, &download).await?;
    pending.ready = Some(download);
    pending.error = None;
    Ok(pending.snapshot())
}

#[tauri::command]
pub(crate) async fn install_app_update(
    app: AppHandle,
    updates: State<'_, Updates>,
    state: State<'_, crate::AppState>,
    version: String,
) -> Result<()> {
    let _install = crate::APP_INSTALL_OR_EXIT.try_lock().map_err(|_| "busy")?;
    let mut pending = updates.0.try_lock().map_err(|_| "busy")?;
    let install = installation().ok_or("manual")?;
    let ready = pending
        .ready
        .as_ref()
        .filter(|ready| ready.release.tag_name == version)
        .cloned()
        .ok_or("stale")?;
    ready.validate(install.kind, pending.prerelease)?;
    let cache = Cache::open(&app, &install)?;
    let archive = cache.package(&ready);
    let ready_owned = ready.clone();
    let prepared = tauri::async_runtime::spawn_blocking(move || -> Result<Staged> {
        verify_file(&ready_owned, &archive)?;
        #[cfg(windows)]
        if ready_owned.kind == Kind::Portable {
            return Ok(Staged::Portable(archive));
        }
        let file = File::open(archive).map_err(|_| "cache")?;
        let mut bytes = Vec::new();
        file.take(ready_owned.size + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "cache")?;
        Ok(Staged::Native(bytes))
    })
    .await
    .map_err(|_| "install")?;
    let staged = match prepared {
        Ok(staged) => staged,
        Err(error) => {
            pending.ready = None;
            cache.prune(None);
            return Err(error);
        }
    };

    // Reject new and queued starts once we have a verified package to apply.
    state
        .update_epoch
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let _updating = crate::Updating(&state.update_epoch);
    let _ = app.emit("app-update-cleanup-started", ());
    let _activity = state.activity_gate.lock().await;
    tokio::time::timeout(crate::APP_EXIT_FINAL_CLEANUP_TIMEOUT, async {
        crate::stop_quest_for_update(&state, &app).await?;
        let game_stop_app = app.clone();
        crate::stop_all_game_simulations_locked(&state, &app, move |exe| {
            let _ = game_stop_app.emit("app-update-game-stopped", exe);
        })
        .await?;
        app.state::<std::sync::Arc<crate::discord_console::ConsoleManager>>()
            .close_all()
            .await;
        Ok::<(), String>(())
    })
    .await
    .map_err(|_| "cleanup")?
    .map_err(|error| {
        eprintln!("Update cleanup failed: {error}");
        "cleanup"
    })?;
    let _ = app.emit("app-update-work-stopped", ());

    #[cfg(windows)]
    if let Staged::Portable(archive) = &staged {
        let pipe = windows::start_worker(&ready, &install.path, archive)?;
        crate::runtime_identity::cleanup_on_exit();
        // The worker waits for EOF on this pipe. Keep it open through process exit.
        std::mem::forget(pipe);
        std::process::exit(0);
    }
    #[cfg(windows)]
    let Staged::Native(bytes) = staged
    else {
        return Err("install");
    };
    #[cfg(not(windows))]
    let Staged::Native(bytes) = staged;
    let path = install.path.clone();
    let update = app
        .updater_builder()
        .pubkey(PUBLIC_KEY.unwrap_or_default().trim())
        .executable_path(&path)
        .version_comparator(|_, remote| {
            normalized_version(&remote.version.to_string())
                > normalized_version(CURRENT_RELEASE.trim())
        });
    #[cfg(windows)]
    let update = update
        .installer_arg({
            let mut arg = std::ffi::OsString::from("INSTALLDIR=\"");
            arg.push(windows::msi_directory(&path).ok_or("manual")?);
            arg.push("\"");
            arg
        })
        .installer_arg("REBOOT=ReallySuppress");
    let update = update
        .build()
        .map_err(|_| "install")?
        .restore_update(serde_json::json!({
            "version": ready.release.tag_name.strip_prefix('v').unwrap_or(&ready.release.tag_name),
            "url": ready.url(),
            "signature": ready.signature.trim()
        }))
        .map_err(|_| "signature")?
        .ok_or("stale")?;
    #[cfg(windows)]
    crate::runtime_identity::cleanup_on_exit();
    update.install(bytes).map_err(|error| {
        eprintln!("Update installer failed: {error}");
        "install"
    })?;
    app.restart();
}

enum Staged {
    Native(Vec<u8>),
    #[cfg(windows)]
    Portable(PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metered_auto_download_requires_both_preferences() {
        let mut pending = Pending {
            auto_download: true,
            ..Pending::default()
        };
        assert!(pending.allows_auto_download(Some(false)));
        assert!(pending.allows_auto_download(None));
        assert!(!pending.allows_auto_download(Some(true)));

        pending.auto_download_on_metered = true;
        assert!(pending.allows_auto_download(Some(true)));

        pending.auto_download = false;
        assert!(!pending.allows_auto_download(Some(false)));
        assert!(!pending.allows_auto_download(Some(true)));
    }

    #[test]
    fn release_candidates_sort_numerically_and_before_stable() {
        assert!(normalized_version("0.13.0-rc2") < normalized_version("0.13.0-rc10"));
        assert!(normalized_version("v0.13.0-rc10") < normalized_version("0.13.0"));
        assert!(normalized_version("0.14.0-alpha").is_none());
        assert!(normalized_version("0.14.0/../../").is_none());
    }

    #[test]
    fn selects_only_the_exact_signed_asset_for_this_package() {
        let mut release: Release = serde_json::from_value(serde_json::json!({
            "tag_name": "0.14.0",
            "assets": [
                {"name": "discord-quest-helper-Windows-x64-0.14.0-setup.msi", "size": 100},
                {"name": "discord-quest-helper-Windows-x64-0.14.0-portable.zip", "size": 200},
                {"name": "discord-quest-helper-Windows-x64-0.14.0-setup.msi.sig", "size": 300}
            ]
        }))
        .unwrap();
        assert_eq!(candidate(&release, Kind::Msi), Some((Kind::Msi, 100)));
        assert_eq!(candidate(&release, Kind::Portable), None);
        release.assets[0].size = MAX_PACKAGE_SIZE + 1;
        assert_eq!(candidate(&release, Kind::Msi), None);
    }
}
