use discord_cdp_launch_core as cdp_launch;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::Manager;

mod inventory;

const DESKTOP_CLIENTS_CONFIG_FILE: &str = "desktop-clients.v1.json";
const DESKTOP_CLIENT_SESSIONS_FILE: &str = "desktop-client-sessions.v1.json";
static STATE_REVISION: AtomicU64 = AtomicU64::new(1);
// Reads may now migrate files. Serialize them with explicit writes so concurrent
// inventory/session requests cannot overwrite or rename each other's temp files.
static CONFIG_IO_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SESSION_IO_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Serialize)]
pub(crate) struct RunningCdpSessionDto {
    channel: cdp_launch::DiscordChannel,
    port: u16,
}

impl From<cdp_launch::RunningCdpSession> for RunningCdpSessionDto {
    fn from(value: cdp_launch::RunningCdpSession) -> Self {
        Self {
            channel: value.channel,
            port: value.port,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct DiscordCdpLaunchResultDto {
    launched_path: String,
    channel: cdp_launch::DiscordChannel,
    port: u16,
    cdp_connected: bool,
    #[serde(rename = "providerId")]
    provider_id: cdp_launch::ProviderId,
    #[serde(rename = "installationId")]
    installation_id: Option<cdp_launch::InstallationId>,
    #[serde(rename = "variantId")]
    variant_id: Option<cdp_launch::VariantId>,
    ownership: cdp_launch::SessionOwnership,
}

impl From<cdp_launch::LaunchResult> for DiscordCdpLaunchResultDto {
    fn from(value: cdp_launch::LaunchResult) -> Self {
        Self {
            launched_path: value.launched_path.to_string_lossy().into_owned(),
            channel: value.channel,
            port: value.port,
            cdp_connected: value.cdp_connected,
            provider_id: value.provider_id,
            installation_id: value.installation_id,
            variant_id: value.variant_id,
            ownership: value.ownership,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientProcessDto {
    provider_id: cdp_launch::ProviderId,
    installation_id: cdp_launch::InstallationId,
    variant_id: Option<cdp_launch::VariantId>,
    executable_path: Option<String>,
    running: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CdpEndpointDto {
    port: u16,
    status: &'static str,
    owner: &'static str,
    owner_provider_id: Option<cdp_launch::ProviderId>,
    target_title: Option<String>,
    runtime: cdp_launch::CdpRuntime,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveryIssueDto {
    provider_id: Option<cdp_launch::ProviderId>,
    code: &'static str,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopClientStateDto {
    installations: Vec<cdp_launch::ClientInstallation>,
    processes: Vec<ClientProcessDto>,
    endpoint: CdpEndpointDto,
    selection: cdp_launch::LaunchSelector,
    discovery_issues: Vec<DiscoveryIssueDto>,
    port: u16,
    revision: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DesktopClientsConfig {
    #[serde(default = "config_version")]
    version: u8,
    #[serde(default)]
    installations: Vec<cdp_launch::ClientInstallation>,
    #[serde(default)]
    selection: cdp_launch::LaunchSelector,
    #[serde(skip)]
    discovery_issues: Vec<DiscoveryIssueDto>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    installation_aliases: HashMap<cdp_launch::InstallationId, cdp_launch::InstallationId>,
}

impl DesktopClientsConfig {
    fn resolve_selection(
        &self,
        mut selection: cdp_launch::LaunchSelector,
    ) -> cdp_launch::LaunchSelector {
        if let cdp_launch::LaunchSelector::Installation { installation_id } = &mut selection {
            if self.installations.iter().any(|install| {
                install.id == *installation_id
                    && install.source == cdp_launch::DiscoverySource::User
            }) {
                return selection;
            }
            for _ in 0..self.installation_aliases.len() {
                let Some(current) = self
                    .installation_aliases
                    .get(installation_id)
                    .filter(|current| *current != installation_id)
                else {
                    break;
                };
                *installation_id = current.clone();
            }
        }
        selection
    }
}

const fn config_version() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopClientCommandError {
    code: &'static str,
    params: serde_json::Value,
    message: String,
}

impl DesktopClientCommandError {
    fn new(code: &'static str, params: serde_json::Value, message: impl Into<String>) -> Self {
        Self {
            code,
            params,
            message: message.into(),
        }
    }
}

impl From<cdp_launch::LaunchError> for DesktopClientCommandError {
    fn from(error: cdp_launch::LaunchError) -> Self {
        let (code, params) = match &error {
            cdp_launch::LaunchError::InstallNotFound { .. } => {
                ("installation_missing", serde_json::json!({}))
            }
            cdp_launch::LaunchError::InvalidInstallation { details } => (
                "installation_invalid",
                serde_json::json!({ "details": details }),
            ),
            cdp_launch::LaunchError::CdpOwnedByOtherClient { port, owner } => (
                "endpoint_owner_conflict",
                serde_json::json!({ "port": port, "owner": owner }),
            ),
            cdp_launch::LaunchError::DesktopClientAlreadyRunning { client } => {
                ("restart_required", serde_json::json!({ "client": client }))
            }
            cdp_launch::LaunchError::DiscordAlreadyRunning { channel } => (
                "restart_required",
                serde_json::json!({ "client": channel.map(|value| value.display_name()) }),
            ),
            cdp_launch::LaunchError::PortOccupied { port } => {
                ("port_occupied", serde_json::json!({ "port": port }))
            }
            cdp_launch::LaunchError::NonDiscordCdpTarget { port } => {
                ("non_discord_cdp", serde_json::json!({ "port": port }))
            }
            cdp_launch::LaunchError::ShutdownTimeout { .. } => {
                ("process_ambiguous", serde_json::json!({}))
            }
            cdp_launch::LaunchError::ReadinessTimeout {
                port,
                timeout,
                last_status,
                target_count,
                discord_target_count,
                main_renderer_found,
            } => (
                "cdp_readiness_timeout",
                serde_json::json!({
                    "port": port,
                    "timeoutMs": timeout.as_millis(),
                    "lastStatus": last_status.as_str(),
                    "targetCount": target_count,
                    "discordTargetCount": discord_target_count,
                    "mainRendererFound": main_renderer_found,
                }),
            ),
            _ => ("launch_failed", serde_json::json!({})),
        };
        Self::new(code, params, error.to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CdpDiagnosticProcessDto {
    pid: u32,
    process_name: String,
    provider_id: Option<cdp_launch::ProviderId>,
    installation_id: Option<cdp_launch::InstallationId>,
    executable_path: Option<String>,
    is_selected_installation: bool,
    has_remote_debugging_port_arg: bool,
    remote_debugging_port: Option<u16>,
    start_time: Option<u64>,
}

impl From<cdp_launch::CdpDiagnosticProcess> for CdpDiagnosticProcessDto {
    fn from(value: cdp_launch::CdpDiagnosticProcess) -> Self {
        Self {
            pid: value.pid,
            process_name: value.process_name,
            provider_id: value.provider_id,
            installation_id: value.installation_id,
            executable_path: value
                .executable_path
                .map(|path| path.to_string_lossy().into_owned()),
            is_selected_installation: value.is_selected_installation,
            has_remote_debugging_port_arg: value.has_remote_debugging_port_arg,
            remote_debugging_port: value.remote_debugging_port,
            start_time: value.start_time,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CdpDiagnosticTargetDto {
    id: String,
    #[serde(rename = "type")]
    target_type: String,
    title: String,
    url: String,
    has_web_socket_debugger_url: bool,
    is_discord_target: bool,
    is_auxiliary_window: bool,
    is_main_renderer: bool,
    classification: &'static str,
    runtime: cdp_launch::CdpRuntime,
}

impl From<cdp_launch::CdpDiagnosticTarget> for CdpDiagnosticTargetDto {
    fn from(value: cdp_launch::CdpDiagnosticTarget) -> Self {
        Self {
            id: value.id,
            target_type: value.target_type,
            title: value.title,
            url: value.url,
            has_web_socket_debugger_url: value.has_web_socket_debugger_url,
            is_discord_target: value.is_discord_target,
            is_auxiliary_window: value.is_auxiliary_window,
            is_main_renderer: value.is_main_renderer,
            classification: value.classification.as_str(),
            runtime: value.runtime,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CdpDiagnosticSnapshotDto {
    timestamp: String,
    port: u16,
    endpoint_status: &'static str,
    endpoint_owner: &'static str,
    owner_provider_id: Option<cdp_launch::ProviderId>,
    selected_client: Option<String>,
    selected_installation_id: Option<cdp_launch::InstallationId>,
    selected_provider_id: Option<cdp_launch::ProviderId>,
    selected_variant_id: Option<cdp_launch::VariantId>,
    selected_executable_path: Option<String>,
    selected_running: bool,
    port_listening: bool,
    cdp_http_reachable: bool,
    cdp_http_status: Option<u16>,
    cdp_response_parseable: bool,
    cdp_target_count: usize,
    discord_target_count: usize,
    main_renderer_found: bool,
    runtime: cdp_launch::CdpRuntime,
    processes: Vec<CdpDiagnosticProcessDto>,
    targets: Vec<CdpDiagnosticTargetDto>,
}

#[tauri::command]
pub(crate) async fn get_cdp_diagnostic_snapshot(
    app: tauri::AppHandle,
    port: Option<u16>,
) -> Result<CdpDiagnosticSnapshotDto, DesktopClientCommandError> {
    let port = port.unwrap_or(cdp_launch::DEFAULT_CDP_PORT);
    if port == 0 {
        return Err(DesktopClientCommandError::new(
            "invalid_port",
            serde_json::json!({ "port": port }),
            "CDP port must be between 1 and 65535.",
        ));
    }
    let config = load_config_async(&app).await?;
    tauri::async_runtime::spawn_blocking(move || {
        let detailed = cdp_launch::detailed_probe_cdp(port);
        let state = build_desktop_client_state_with_probe(config, port, &detailed);
        let selected_installation =
            diagnostic_selected_installation(&state.selection, &state.installations);
        let (selected_provider_id, selected_variant_id) =
            diagnostic_selected_provider_and_variant(&state.selection, selected_installation);
        let selected_installation_id =
            selected_installation.map(|installation| installation.id.clone());
        let processes = cdp_launch::cdp_diagnostic_processes(
            &state.installations,
            selected_installation_id.as_ref(),
            port,
        );
        let selected_running = state
            .processes
            .iter()
            .any(|process| client_process_matches_selector(process, &state.selection));
        let discord_target_count = detailed
            .targets
            .iter()
            .filter(|target| target.is_discord_target)
            .count();
        let main_renderer_found = detailed
            .targets
            .iter()
            .any(|target| target.is_main_renderer);
        Ok(CdpDiagnosticSnapshotDto {
            timestamp: chrono::Utc::now().to_rfc3339(),
            port,
            endpoint_status: detailed.status.as_str(),
            endpoint_owner: state.endpoint.owner,
            owner_provider_id: state.endpoint.owner_provider_id,
            selected_client: selected_installation.map(|value| value.display_name.clone()),
            selected_installation_id,
            selected_provider_id,
            selected_variant_id,
            selected_executable_path: selected_installation
                .and_then(installation_executable_path)
                .map(|path| path.to_string_lossy().into_owned()),
            selected_running,
            port_listening: detailed.port_listening,
            cdp_http_reachable: detailed.http_reachable,
            cdp_http_status: detailed.http_status,
            cdp_response_parseable: detailed.response_parseable,
            cdp_target_count: detailed.targets.len(),
            discord_target_count,
            main_renderer_found,
            runtime: detailed.runtime,
            processes: processes.into_iter().map(Into::into).collect(),
            targets: detailed.targets.into_iter().map(Into::into).collect(),
        })
    })
    .await
    .map_err(|error| {
        DesktopClientCommandError::new(
            "diagnostic_failed",
            serde_json::json!({ "port": port }),
            format!("CDP diagnostic task failed: {error}"),
        )
    })?
}

#[tauri::command]
pub(crate) async fn is_discord_running(channel: Option<String>) -> Result<bool, String> {
    let channel =
        cdp_launch::parse_discord_channel(channel.as_deref()).map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || cdp_launch::is_discord_running(channel))
        .await
        .map_err(|error| format!("Discord process scan task failed: {error}"))?
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(crate) async fn list_running_discord_cdp_sessions() -> Result<Vec<RunningCdpSessionDto>, String>
{
    tauri::async_runtime::spawn_blocking(cdp_launch::list_running_discord_cdp_sessions)
        .await
        .map_err(|error| format!("Discord CDP process scan task failed: {error}"))?
        .map(|sessions| sessions.into_iter().map(Into::into).collect())
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub(crate) async fn list_running_desktop_cdp_sessions(
    app: tauri::AppHandle,
) -> Result<Vec<cdp_launch::DesktopCdpSession>, DesktopClientCommandError> {
    let journal = load_session_journal_async(&app).await?;
    let mut sessions =
        tauri::async_runtime::spawn_blocking(cdp_launch::list_running_desktop_cdp_sessions)
            .await
            .map_err(|error| {
                DesktopClientCommandError::new(
                    "scan_failed",
                    serde_json::json!({}),
                    format!("Desktop client session scan failed: {error}"),
                )
            })?
            .map_err(DesktopClientCommandError::from)?;
    for session in &mut sessions {
        match find_managed_journal_session(&journal, session) {
            Ok(Some(managed)) => {
                session.ownership = cdp_launch::SessionOwnership::Managed;
                session.installation_id = managed.installation_id.clone();
                if session.variant_id.is_none() {
                    session.variant_id = managed.variant_id.clone();
                }
            }
            Err(()) => {
                session.ownership = cdp_launch::SessionOwnership::AmbiguousExternal;
            }
            Ok(None) => {}
        }
    }
    // A process scan is best-effort: a transient miss must not turn a session
    // launched by Helper into an external session on the next scan. Journal
    // entries are removed after an explicit restore instead.
    Ok(sessions)
}

#[tauri::command]
pub(crate) async fn restore_desktop_client_session(
    app: tauri::AppHandle,
    installation_id: String,
    port: u16,
    confirm_external: Option<bool>,
) -> Result<(), DesktopClientCommandError> {
    let installation_id = cdp_launch::InstallationId(installation_id);
    let journal = load_session_journal_async(&app).await?;
    #[cfg(windows)]
    let installation_id = inventory::resolve_session_id(&journal, installation_id);
    let managed_sessions: Vec<_> = journal
        .iter()
        .filter(|session| {
            session.installation_id.as_ref() == Some(&installation_id) && session.port == port
        })
        .collect();
    if managed_sessions.is_empty() && !confirm_external.unwrap_or(false) {
        return Err(DesktopClientCommandError::new(
            "external_confirmation_required",
            serde_json::json!({ "installationId": installation_id, "port": port }),
            "This CDP session was started outside Helper and requires explicit confirmation.",
        ));
    }
    let live_session = if !managed_sessions.is_empty() {
        let sessions =
            tauri::async_runtime::spawn_blocking(cdp_launch::list_running_desktop_cdp_sessions)
                .await
                .map_err(|error| {
                    DesktopClientCommandError::new(
                        "scan_failed",
                        serde_json::json!({ "port": port }),
                        format!("Desktop client session scan failed: {error}"),
                    )
                })?
                .map_err(DesktopClientCommandError::from)?;
        let mut matches = Vec::new();
        for managed in managed_sessions {
            for session in find_live_sessions_for_managed(&sessions, managed) {
                if !matches.contains(&session) {
                    matches.push(session);
                }
            }
        }
        match matches.as_slice() {
            [session] => Some(session.clone()),
            [] => {
                return Err(DesktopClientCommandError::new(
                    "process_ambiguous",
                    serde_json::json!({ "port": port }),
                    "The managed CDP session is no longer mapped to a running desktop client.",
                ));
            }
            _ => {
                return Err(DesktopClientCommandError::new(
                    "process_ambiguous",
                    serde_json::json!({ "port": port }),
                    "The managed CDP session maps to multiple running desktop clients.",
                ));
            }
        }
    } else {
        None
    };
    let config = load_config_async(&app).await?;
    let cleanup_config = config.clone();
    let state =
        tauri::async_runtime::spawn_blocking(move || build_desktop_client_state(config, port))
            .await
            .map_err(|error| {
                DesktopClientCommandError::new(
                    "scan_failed",
                    serde_json::json!({}),
                    format!("Desktop client scan failed: {error}"),
                )
            })?;
    let installation = state
        .installations
        .iter()
        .find(|install| install.id == installation_id)
        .cloned()
        .ok_or_else(|| {
            DesktopClientCommandError::new(
                "installation_missing",
                serde_json::json!({ "installationId": installation_id }),
                "The CDP session installation could not be located for restoration.",
            )
        })?;
    let installation = live_session
        .as_ref()
        .and_then(|session| session.executable_path.as_ref())
        .map(|path| installation_with_running_path(installation.clone(), path))
        .unwrap_or(installation);
    tauri::async_runtime::spawn_blocking(move || {
        cdp_launch::restore_desktop_client_to_normal(&installation, port)
    })
    .await
    .map_err(|error| {
        DesktopClientCommandError::new(
            "restore_failed",
            serde_json::json!({ "port": port }),
            format!("Desktop client restore task failed: {error}"),
        )
    })?
    .map_err(|error| {
        DesktopClientCommandError::new(
            "restore_failed",
            serde_json::json!({ "port": port }),
            error.to_string(),
        )
    })?;
    let restored: Vec<_> = journal
        .into_iter()
        .filter(|session| {
            session.installation_id.as_ref() == Some(&installation_id) && session.port == port
        })
        .collect();
    update_session_journal(&app, |journal| {
        inventory::remove_restored_sessions(
            journal,
            &restored,
            &cleanup_config,
            &state.installations,
        )
    })
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopClientInventoryDto {
    official_installed: bool,
    vesktop_installed: bool,
    official_running: bool,
    vesktop_running: bool,
    cdp_owner: &'static str,
    stable_installed: bool,
    ptb_installed: bool,
    canary_installed: bool,
    stable_running: bool,
    ptb_running: bool,
    canary_running: bool,
}

#[cfg(test)]
fn desktop_client_inventory(
    installs: &[cdp_launch::DiscordInstall],
    vesktop_installed: bool,
    vesktop_running: bool,
    official_running: bool,
    channel_running: [bool; 3],
    cdp_owner: &'static str,
) -> DesktopClientInventoryDto {
    DesktopClientInventoryDto {
        official_installed: !installs.is_empty(),
        vesktop_installed,
        official_running,
        vesktop_running,
        cdp_owner,
        stable_installed: installs
            .iter()
            .any(|install| install.channel == cdp_launch::DiscordChannel::Stable),
        ptb_installed: installs
            .iter()
            .any(|install| install.channel == cdp_launch::DiscordChannel::Ptb),
        canary_installed: installs
            .iter()
            .any(|install| install.channel == cdp_launch::DiscordChannel::Canary),
        stable_running: channel_running[0],
        ptb_running: channel_running[1],
        canary_running: channel_running[2],
    }
}

/// Compatibility adapter retained for one release. New UI consumes the atomic snapshot.
#[tauri::command]
pub(crate) async fn list_desktop_clients(
    app: tauri::AppHandle,
    port: Option<u16>,
) -> Result<DesktopClientInventoryDto, String> {
    let state = get_desktop_client_state(app, port)
        .await
        .map_err(|error| error.message)?;
    let official = cdp_launch::ProviderId::official_discord();
    let vesktop = cdp_launch::ProviderId::vesktop();
    let installed = |provider: &cdp_launch::ProviderId, variant: Option<&str>| {
        state.installations.iter().any(|install| {
            &install.provider_id == provider
                && variant
                    .is_none_or(|value| install.variant_id.as_ref().is_some_and(|id| id.0 == value))
                && install.validation == cdp_launch::ValidationState::Valid
        })
    };
    let running = |provider: &cdp_launch::ProviderId, variant: Option<&str>| {
        state.processes.iter().any(|process| {
            &process.provider_id == provider
                && process.running
                && variant
                    .is_none_or(|value| process.variant_id.as_ref().is_some_and(|id| id.0 == value))
        })
    };
    Ok(DesktopClientInventoryDto {
        official_installed: installed(&official, None),
        vesktop_installed: installed(&vesktop, None),
        official_running: running(&official, None),
        vesktop_running: running(&vesktop, None),
        cdp_owner: state.endpoint.owner,
        stable_installed: installed(&official, Some("stable")),
        ptb_installed: installed(&official, Some("ptb")),
        canary_installed: installed(&official, Some("canary")),
        stable_running: running(&official, Some("stable")),
        ptb_running: running(&official, Some("ptb")),
        canary_running: running(&official, Some("canary")),
    })
}

#[tauri::command]
pub(crate) async fn get_desktop_client_state(
    app: tauri::AppHandle,
    port: Option<u16>,
) -> Result<DesktopClientStateDto, DesktopClientCommandError> {
    let port = port.unwrap_or(cdp_launch::DEFAULT_CDP_PORT);
    if port == 0 {
        return Err(DesktopClientCommandError::new(
            "invalid_port",
            serde_json::json!({ "port": port }),
            "CDP port must be between 1 and 65535.",
        ));
    }
    let config = load_config_async(&app).await?;
    tauri::async_runtime::spawn_blocking(move || build_desktop_client_state(config, port))
        .await
        .map_err(|error| {
            DesktopClientCommandError::new(
                "scan_failed",
                serde_json::json!({}),
                format!("Desktop client scan task failed: {error}"),
            )
        })
}

#[tauri::command]
pub(crate) async fn add_desktop_client_installation(
    app: tauri::AppHandle,
    provider_id: String,
    path: String,
    port: Option<u16>,
) -> Result<DesktopClientStateDto, DesktopClientCommandError> {
    let provider_id = cdp_launch::ProviderId(provider_id);
    let mut installation =
        cdp_launch::custom_executable_installation(&provider_id, PathBuf::from(path))
            .map_err(DesktopClientCommandError::from)?;
    if installation.validation != cdp_launch::ValidationState::Valid {
        return Err(DesktopClientCommandError::new(
            "installation_missing",
            serde_json::json!({ "installationId": installation.id }),
            "The selected executable does not exist.",
        ));
    }
    installation.source = cdp_launch::DiscoverySource::User;
    update_config(&app, |config| {
        config
            .installations
            .retain(|existing| existing.id != installation.id);
        config.installations.insert(0, installation.clone());
        config.selection = cdp_launch::LaunchSelector::Installation {
            installation_id: installation.id,
        };
        Ok(())
    })?;
    get_desktop_client_state(app, port).await
}

#[tauri::command]
pub(crate) async fn remove_desktop_client_installation(
    app: tauri::AppHandle,
    installation_id: String,
    port: Option<u16>,
) -> Result<DesktopClientStateDto, DesktopClientCommandError> {
    let installation_id = cdp_launch::InstallationId(installation_id);
    update_config(&app, |config| {
        config
            .installations
            .retain(|install| install.id != installation_id);
        if matches!(&config.selection, cdp_launch::LaunchSelector::Installation { installation_id: selected } if selected == &installation_id)
        {
            config.selection = cdp_launch::LaunchSelector::Auto;
        }
        Ok(())
    })?;
    get_desktop_client_state(app, port).await
}

#[tauri::command]
pub(crate) async fn set_desktop_client_selection(
    app: tauri::AppHandle,
    selection: cdp_launch::LaunchSelector,
    port: Option<u16>,
) -> Result<DesktopClientStateDto, DesktopClientCommandError> {
    let config = load_config_async(&app).await?;
    let selection = config.resolve_selection(selection);
    let mut candidate = None;
    if let cdp_launch::LaunchSelector::Installation { installation_id } = &selection {
        if !config
            .installations
            .iter()
            .any(|install| &install.id == installation_id)
        {
            let scan_port = port.unwrap_or(cdp_launch::DEFAULT_CDP_PORT);
            let requested_id = installation_id.clone();
            let scan_config = config.clone();
            let discovered = tauri::async_runtime::spawn_blocking(move || {
                build_desktop_client_state(scan_config, scan_port)
                    .installations
                    .into_iter()
                    .find(|install| install.id == requested_id)
            })
            .await
            .map_err(|error| {
                DesktopClientCommandError::new(
                    "scan_failed",
                    serde_json::json!({}),
                    format!("Desktop client scan task failed: {error}"),
                )
            })?
            .ok_or_else(|| {
                DesktopClientCommandError::new(
                    "installation_missing",
                    serde_json::json!({ "installationId": installation_id }),
                    "The selected installation is no longer available.",
                )
            })?;
            candidate = Some(discovered);
        }
    }
    update_config(&app, |current| {
        // Merge only this selection edit into the latest file, never the
        // inventory snapshot taken before the asynchronous scan.
        if let Some(install) = candidate {
            if !current
                .installations
                .iter()
                .any(|existing| existing.id == install.id)
            {
                current.installations.push(install);
            }
        }
        current.selection = current.resolve_selection(selection);
        Ok(())
    })?;
    get_desktop_client_state(app, port).await
}

#[tauri::command]
pub(crate) async fn launch_desktop_client_cdp(
    app: tauri::AppHandle,
    port: Option<u16>,
    selection: Option<cdp_launch::LaunchSelector>,
    restart_existing: Option<bool>,
) -> Result<DiscordCdpLaunchResultDto, DesktopClientCommandError> {
    let config = load_config_async(&app).await?;
    let selector = config.resolve_selection(selection.unwrap_or_else(|| config.selection.clone()));
    let port = port.unwrap_or(cdp_launch::DEFAULT_CDP_PORT);
    let restart_existing = restart_existing.unwrap_or(false);
    if restart_existing {
        let selector_for_resolution = selector.clone();
        let config_for_resolution = config.clone();
        tauri::async_runtime::spawn_blocking(move || {
            resolve_conflicting_endpoint(
                &selector_for_resolution,
                &config_for_resolution,
                port,
                cdp_launch::inspect_cdp_port_owner(port),
            )
        })
        .await
        .map_err(|error| {
            DesktopClientCommandError::new(
                "restore_failed",
                serde_json::json!({ "port": port }),
                format!("CDP owner switch task failed: {error}"),
            )
        })??;
    }
    let options = options_for_selector(port, &selector, &config, restart_existing)?;
    eprintln!(
        "[cdp-launch] selected client={} variant={} port={port}",
        options.client.as_str(),
        options
            .channel
            .map(|channel| channel.as_str())
            .unwrap_or("auto")
    );
    let result =
        tauri::async_runtime::spawn_blocking(move || cdp_launch::launch_discord_with_cdp(options))
            .await
            .map_err(|error| {
                DesktopClientCommandError::new(
                    "launch_task_failed",
                    serde_json::json!({}),
                    format!("CDP launcher task failed: {error}"),
                )
            })?
            .map_err(DesktopClientCommandError::from)?;
    record_managed_session(&app, &result)?;
    Ok(result.into())
}

fn resolve_conflicting_endpoint(
    selector: &cdp_launch::LaunchSelector,
    config: &DesktopClientsConfig,
    port: u16,
    owner: cdp_launch::CdpPortOwner,
) -> Result<(), DesktopClientCommandError> {
    // Equibop is started outside Helper. Only its user can free the port.
    if owner == cdp_launch::CdpPortOwner::Equibop {
        return Err(cdp_launch::LaunchError::CdpOwnedByOtherClient {
            port,
            owner: owner.as_str(),
        }
        .into());
    }
    let (selected_provider, selected_installation_id, selected_variant_id) = match selector {
        cdp_launch::LaunchSelector::Auto => return Ok(()),
        cdp_launch::LaunchSelector::Provider {
            provider_id,
            variant_id,
        } => (provider_id.clone(), None, variant_id.clone()),
        cdp_launch::LaunchSelector::Installation { installation_id } => (
            config
                .installations
                .iter()
                .find(|install| &install.id == installation_id)
                .map(|install| install.provider_id.clone())
                .ok_or_else(|| {
                    DesktopClientCommandError::new(
                        "installation_missing",
                        serde_json::json!({ "installationId": installation_id }),
                        "The selected installation is no longer configured.",
                    )
                })?,
            Some(installation_id.clone()),
            None,
        ),
    };
    let Some(owner_provider) = owner.provider_id() else {
        return Ok(());
    };
    if owner_provider == selected_provider
        && selected_installation_id.is_none()
        && selected_variant_id.is_none()
    {
        return Ok(());
    }
    let sessions =
        cdp_launch::list_running_desktop_cdp_sessions().map_err(DesktopClientCommandError::from)?;
    let mut owner_sessions = sessions
        .into_iter()
        .filter(|session| session.port == port && session.provider_id == owner_provider);
    let owner_session = owner_sessions
        .next()
        .filter(|_| owner_sessions.next().is_none())
        .ok_or_else(|| {
            DesktopClientCommandError::new(
                "process_ambiguous",
                serde_json::json!({ "port": port, "providerId": owner_provider }),
                "The current CDP owner could not be mapped to one exact installation.",
            )
        })?;
    if owner_provider == selected_provider
        && session_matches_selection(
            &owner_session,
            &selected_provider,
            selected_installation_id.as_ref(),
            selected_variant_id.as_ref(),
        )
    {
        return Ok(());
    }
    let installation_id = owner_session.installation_id.ok_or_else(|| {
        DesktopClientCommandError::new(
            "process_ambiguous",
            serde_json::json!({ "port": port, "providerId": owner_provider }),
            "The current CDP owner installation is ambiguous.",
        )
    })?;
    let state = build_desktop_client_state(config.clone(), port);
    let installation = state
        .installations
        .iter()
        .find(|install| install.id == installation_id)
        .ok_or_else(|| {
            DesktopClientCommandError::new(
                "installation_missing",
                serde_json::json!({ "installationId": installation_id }),
                "The current CDP owner installation could not be located.",
            )
        })?;
    cdp_launch::restore_desktop_client_to_normal(installation, port).map_err(|error| {
        DesktopClientCommandError::new(
            "restore_failed",
            serde_json::json!({ "port": port, "providerId": owner_provider }),
            error.to_string(),
        )
    })
}

#[tauri::command]
pub(crate) async fn launch_discord_cdp(
    app: tauri::AppHandle,
    port: Option<u16>,
    channel: Option<String>,
    client: Option<String>,
) -> Result<DiscordCdpLaunchResultDto, String> {
    launch_compat(app, port, channel, client, false).await
}

#[tauri::command]
pub(crate) async fn restart_discord_cdp(
    app: tauri::AppHandle,
    port: Option<u16>,
    channel: Option<String>,
    client: Option<String>,
) -> Result<DiscordCdpLaunchResultDto, String> {
    launch_compat(app, port, channel, client, true).await
}

async fn launch_compat(
    app: tauri::AppHandle,
    port: Option<u16>,
    channel: Option<String>,
    client: Option<String>,
    restart_existing: bool,
) -> Result<DiscordCdpLaunchResultDto, String> {
    let channel =
        cdp_launch::parse_discord_channel(channel.as_deref()).map_err(|error| error.to_string())?;
    let client = cdp_launch::parse_desktop_client_preference(client.as_deref())
        .map_err(|error| error.to_string())?;
    let config = load_config_async(&app)
        .await
        .map_err(|error| error.message)?;
    let installation = matching_saved_installation(&config, client);
    let options = cdp_launch::LaunchOptions {
        port: port.unwrap_or(cdp_launch::DEFAULT_CDP_PORT),
        channel,
        client,
        installation,
        restart_existing,
        ..Default::default()
    };
    let result =
        tauri::async_runtime::spawn_blocking(move || cdp_launch::launch_discord_with_cdp(options))
            .await
            .map_err(|error| format!("CDP launcher task failed: {error}"))?
            .map_err(|error| error.to_string())?;
    record_managed_session(&app, &result).map_err(|error| error.message)?;
    Ok(result.into())
}

fn build_desktop_client_state(config: DesktopClientsConfig, port: u16) -> DesktopClientStateDto {
    let detailed = cdp_launch::detailed_probe_cdp(port);
    build_desktop_client_state_with_probe(config, port, &detailed)
}

fn build_desktop_client_state_with_probe(
    config: DesktopClientsConfig,
    port: u16,
    detailed: &cdp_launch::DetailedCdpProbeResult,
) -> DesktopClientStateDto {
    let mut issues = config.discovery_issues.clone();
    let mut installations: Vec<_> = config
        .installations
        .iter()
        .cloned()
        .map(cdp_launch::refresh_installation_validation)
        .collect();
    let mut seen: HashSet<_> = installations
        .iter()
        .map(|install| install.id.clone())
        .collect();

    #[cfg(windows)]
    for install in windows_registry_vesktop_installations() {
        if seen.insert(install.id.clone()) {
            installations.push(install);
        }
    }

    let (discovered, discovery_errors) = cdp_launch::discover_client_installations();
    for install in discovered {
        if seen.insert(install.id.clone()) {
            installations.push(install);
        }
    }
    issues.extend(
        discovery_errors
            .into_iter()
            .map(|message| DiscoveryIssueDto {
                provider_id: None,
                code: "scan_failed",
                message,
            }),
    );

    let processes = installations
        .iter()
        .filter_map(|install| {
            let running = cdp_launch::is_client_installation_running(install).unwrap_or(false);
            running.then(|| ClientProcessDto {
                provider_id: install.provider_id.clone(),
                installation_id: install.id.clone(),
                variant_id: install.variant_id.clone(),
                executable_path: installation_executable_path(install)
                    .map(|path| path.to_string_lossy().into_owned()),
                running,
            })
        })
        .collect();
    DesktopClientStateDto {
        installations,
        processes,
        endpoint: endpoint_dto(port, detailed, cdp_launch::inspect_cdp_port_owner(port)),
        selection: config.selection,
        discovery_issues: issues,
        port,
        revision: STATE_REVISION.fetch_add(1, Ordering::SeqCst),
    }
}

fn endpoint_dto(
    port: u16,
    detailed: &cdp_launch::DetailedCdpProbeResult,
    inspected_owner: cdp_launch::CdpPortOwner,
) -> CdpEndpointDto {
    let probe = detailed.status.clone();
    let owner = if inspected_owner == cdp_launch::CdpPortOwner::None
        && (detailed.port_listening || probe != cdp_launch::CdpProbeStatus::Unreachable)
    {
        cdp_launch::CdpPortOwner::Other
    } else {
        inspected_owner
    };
    let (status, target_title) = match probe {
        cdp_launch::CdpProbeStatus::Unreachable => ("unreachable", None),
        cdp_launch::CdpProbeStatus::PortOccupied => ("occupiedNonCdp", None),
        cdp_launch::CdpProbeStatus::CdpWithoutDiscordTarget => ("cdpWithoutDiscordTarget", None),
        cdp_launch::CdpProbeStatus::DiscordReady { target_title } => ("discordReady", target_title),
    };
    CdpEndpointDto {
        port,
        status,
        owner: owner.as_str(),
        owner_provider_id: owner.provider_id(),
        target_title,
        runtime: detailed.runtime.clone(),
    }
}

fn options_for_selector(
    port: u16,
    selector: &cdp_launch::LaunchSelector,
    config: &DesktopClientsConfig,
    restart_existing: bool,
) -> Result<cdp_launch::LaunchOptions, DesktopClientCommandError> {
    let (client, installation, channel) = match selector {
        cdp_launch::LaunchSelector::Auto => (cdp_launch::DesktopClientPreference::Auto, None, None),
        cdp_launch::LaunchSelector::Provider {
            provider_id,
            variant_id,
        } if provider_id == &cdp_launch::ProviderId::official_discord() => {
            let channel = variant_id
                .as_ref()
                .map(|variant| cdp_launch::parse_discord_channel(Some(&variant.0)))
                .transpose()
                .map_err(DesktopClientCommandError::from)?
                .flatten();
            (cdp_launch::DesktopClientPreference::Official, None, channel)
        }
        cdp_launch::LaunchSelector::Provider { provider_id, .. }
            if provider_id == &cdp_launch::ProviderId::vesktop() =>
        {
            (cdp_launch::DesktopClientPreference::Vesktop, None, None)
        }
        cdp_launch::LaunchSelector::Provider { provider_id, .. } => {
            return Err(DesktopClientCommandError::new(
                "provider_unsupported",
                serde_json::json!({ "providerId": provider_id }),
                format!(
                    "Unsupported desktop client provider: {}",
                    provider_id.as_str()
                ),
            ))
        }
        cdp_launch::LaunchSelector::Installation { installation_id } => {
            let installation = config
                .installations
                .iter()
                .find(|install| &install.id == installation_id)
                .cloned()
                .ok_or_else(|| {
                    DesktopClientCommandError::new(
                        "installation_missing",
                        serde_json::json!({ "installationId": installation_id }),
                        "The selected desktop client installation is no longer configured.",
                    )
                })?;
            let installation = cdp_launch::refresh_installation_validation(installation);
            if installation.validation != cdp_launch::ValidationState::Valid {
                return Err(DesktopClientCommandError::new(
                    "installation_missing",
                    serde_json::json!({ "installationId": installation_id }),
                    "The selected desktop client installation must be relocated.",
                ));
            }
            let client = if installation.provider_id == cdp_launch::ProviderId::vesktop() {
                cdp_launch::DesktopClientPreference::Vesktop
            } else {
                cdp_launch::DesktopClientPreference::Official
            };
            let channel = installation
                .variant_id
                .as_ref()
                .and_then(|variant| cdp_launch::parse_discord_channel(Some(&variant.0)).ok())
                .flatten();
            (client, Some(installation), channel)
        }
    };
    Ok(cdp_launch::LaunchOptions {
        port,
        channel,
        client,
        installation,
        restart_existing,
        ..Default::default()
    })
}

fn matching_saved_installation(
    config: &DesktopClientsConfig,
    client: cdp_launch::DesktopClientPreference,
) -> Option<cdp_launch::ClientInstallation> {
    let cdp_launch::LaunchSelector::Installation { installation_id } = &config.selection else {
        return None;
    };
    config.installations.iter().find_map(|install| {
        if &install.id != installation_id {
            return None;
        }
        let provider_matches = match client {
            cdp_launch::DesktopClientPreference::Auto => true,
            cdp_launch::DesktopClientPreference::Official => {
                install.provider_id == cdp_launch::ProviderId::official_discord()
            }
            cdp_launch::DesktopClientPreference::Vesktop => {
                install.provider_id == cdp_launch::ProviderId::vesktop()
            }
        };
        provider_matches.then(|| cdp_launch::refresh_installation_validation(install.clone()))
    })
}

pub(crate) fn installation_executable_path(
    install: &cdp_launch::ClientInstallation,
) -> Option<&Path> {
    match &install.launch_target {
        cdp_launch::LaunchTarget::Executable { path, .. } => Some(path),
        cdp_launch::LaunchTarget::MacBundle {
            executable_path, ..
        } => Some(executable_path),
        cdp_launch::LaunchTarget::Flatpak { .. } => None,
    }
}

fn diagnostic_selected_installation<'a>(
    selector: &cdp_launch::LaunchSelector,
    installations: &'a [cdp_launch::ClientInstallation],
) -> Option<&'a cdp_launch::ClientInstallation> {
    let cdp_launch::LaunchSelector::Installation { installation_id } = selector else {
        return None;
    };
    installations
        .iter()
        .find(|installation| &installation.id == installation_id)
}

fn diagnostic_selected_provider_and_variant(
    selector: &cdp_launch::LaunchSelector,
    selected_installation: Option<&cdp_launch::ClientInstallation>,
) -> (
    Option<cdp_launch::ProviderId>,
    Option<cdp_launch::VariantId>,
) {
    match selector {
        cdp_launch::LaunchSelector::Auto => (None, None),
        cdp_launch::LaunchSelector::Provider {
            provider_id,
            variant_id,
        } => (Some(provider_id.clone()), variant_id.clone()),
        cdp_launch::LaunchSelector::Installation { .. } => {
            selected_installation.map_or((None, None), |installation| {
                (
                    Some(installation.provider_id.clone()),
                    installation.variant_id.clone(),
                )
            })
        }
    }
}

fn client_process_matches_selector(
    process: &ClientProcessDto,
    selector: &cdp_launch::LaunchSelector,
) -> bool {
    match selector {
        cdp_launch::LaunchSelector::Auto => false,
        cdp_launch::LaunchSelector::Provider {
            provider_id,
            variant_id,
        } => {
            &process.provider_id == provider_id
                && variant_id
                    .as_ref()
                    .is_none_or(|variant| process.variant_id.as_ref() == Some(variant))
        }
        cdp_launch::LaunchSelector::Installation { installation_id } => {
            &process.installation_id == installation_id
        }
    }
}

fn config_path(app: &tauri::AppHandle) -> Result<PathBuf, DesktopClientCommandError> {
    app.path()
        .app_config_dir()
        .map(|directory| directory.join(DESKTOP_CLIENTS_CONFIG_FILE))
        .map_err(|error| {
            DesktopClientCommandError::new(
                "config_unavailable",
                serde_json::json!({}),
                format!("Desktop client config directory is unavailable: {error}"),
            )
        })
}

async fn load_config_async(
    app: &tauri::AppHandle,
) -> Result<DesktopClientsConfig, DesktopClientCommandError> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || load_config(&app))
        .await
        .map_err(|_| {
            DesktopClientCommandError::new(
                "scan_failed",
                serde_json::json!({}),
                "Desktop client scan task failed.",
            )
        })?
}

fn config_contents_equal(left: &DesktopClientsConfig, right: &DesktopClientsConfig) -> bool {
    serde_json::to_value(left).expect("config is serializable")
        == serde_json::to_value(right).expect("config is serializable")
}

fn load_config(app: &tauri::AppHandle) -> Result<DesktopClientsConfig, DesktopClientCommandError> {
    load_config_at(&config_path(app)?)
}

fn load_config_at(path: &Path) -> Result<DesktopClientsConfig, DesktopClientCommandError> {
    let original = {
        let _guard = CONFIG_IO_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        read_config_at(path)?
    };
    // Installation scans run on a blocking worker, outside the file lock.
    let mut config = inventory::refresh_config(original.clone());
    let guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let latest = read_config_at(path)?;
    if !config_contents_equal(&original, &latest) {
        // An explicit edit won the race. Refresh its state in memory and let a
        // later read persist the migration instead of overwriting the edit.
        drop(guard);
        return Ok(inventory::refresh_config(latest));
    }
    if !config_contents_equal(&original, &config)
        && !config
            .discovery_issues
            .iter()
            .any(|issue| issue.code == "scan_failed")
    {
        if let Err(error) = write_config_at(path, &config) {
            eprintln!(
                "[desktop-clients] Could not persist installation migration ({})",
                error.code
            );
            config.discovery_issues.push(DiscoveryIssueDto {
                provider_id: None,
                code: "migration_not_saved",
                message: "Installation changes could not be saved. The next refresh will retry."
                    .into(),
            });
        }
    }
    Ok(config)
}

fn read_config_at(path: &Path) -> Result<DesktopClientsConfig, DesktopClientCommandError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            DesktopClientCommandError::new(
                "config_invalid",
                serde_json::json!({}),
                format!("Desktop client config is invalid: {error}"),
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DesktopClientsConfig {
            version: config_version(),
            ..Default::default()
        }),
        Err(error) => Err(DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            format!("Desktop client config could not be read: {error}"),
        )),
    }
}

fn update_config(
    app: &tauri::AppHandle,
    mutate: impl FnOnce(&mut DesktopClientsConfig) -> Result<(), DesktopClientCommandError>,
) -> Result<(), DesktopClientCommandError> {
    update_config_at(&config_path(app)?, mutate)
}

fn update_config_at(
    path: &Path,
    mutate: impl FnOnce(&mut DesktopClientsConfig) -> Result<(), DesktopClientCommandError>,
) -> Result<(), DesktopClientCommandError> {
    let _guard = CONFIG_IO_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut config = read_config_at(path)?;
    mutate(&mut config)?;
    write_config_at(path, &config)
}

fn write_config_at(
    path: &Path,
    config: &DesktopClientsConfig,
) -> Result<(), DesktopClientCommandError> {
    let parent = path.parent().ok_or_else(|| {
        DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            "Desktop client config path has no parent directory.",
        )
    })?;
    std::fs::create_dir_all(parent).map_err(|error| {
        DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            format!("Desktop client config directory could not be created: {error}"),
        )
    })?;
    let temporary = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(config).map_err(|error| {
        DesktopClientCommandError::new(
            "config_invalid",
            serde_json::json!({}),
            format!("Desktop client config could not be serialized: {error}"),
        )
    })?;
    std::fs::write(&temporary, bytes)
        .and_then(|_| std::fs::rename(&temporary, path))
        .map_err(|error| {
            DesktopClientCommandError::new(
                "config_unavailable",
                serde_json::json!({}),
                format!("Desktop client config could not be saved: {error}"),
            )
        })
}

fn session_journal_path(app: &tauri::AppHandle) -> Result<PathBuf, DesktopClientCommandError> {
    app.path()
        .app_config_dir()
        .map(|directory| directory.join(DESKTOP_CLIENT_SESSIONS_FILE))
        .map_err(|error| {
            DesktopClientCommandError::new(
                "config_unavailable",
                serde_json::json!({}),
                format!("Desktop client session journal is unavailable: {error}"),
            )
        })
}

async fn load_session_journal_async(
    app: &tauri::AppHandle,
) -> Result<Vec<cdp_launch::DesktopCdpSession>, DesktopClientCommandError> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || load_session_journal(&app))
        .await
        .map_err(|_| {
            DesktopClientCommandError::new(
                "scan_failed",
                serde_json::json!({}),
                "Desktop session scan task failed.",
            )
        })?
}

fn read_session_journal(
    app: &tauri::AppHandle,
) -> Result<Vec<cdp_launch::DesktopCdpSession>, DesktopClientCommandError> {
    match std::fs::read(session_journal_path(app)?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
            DesktopClientCommandError::new(
                "config_invalid",
                serde_json::json!({}),
                "Desktop client session journal is invalid.",
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            "Desktop client session journal could not be read.",
        )),
    }
}

fn load_session_journal(
    app: &tauri::AppHandle,
) -> Result<Vec<cdp_launch::DesktopCdpSession>, DesktopClientCommandError> {
    let original = {
        let _guard = SESSION_IO_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        read_session_journal(app)?
    };
    if original.is_empty() {
        return Ok(original);
    }
    let config = match load_config(app) {
        Ok(config) => config,
        Err(error) => {
            eprintln!(
                "[desktop-clients] Skipping session migration ({})",
                error.code
            );
            return Ok(original);
        }
    };
    let (discovered, _) = cdp_launch::discover_client_installations();
    let mut sessions = original.clone();
    if !inventory::migrate_session_ids(&mut sessions, &config, &discovered) {
        return Ok(sessions);
    }
    let guard = SESSION_IO_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut latest = read_session_journal(app)?;
    if latest != original {
        drop(guard);
        inventory::migrate_session_ids(&mut latest, &config, &discovered);
        return Ok(latest);
    }
    if let Err(error) = write_session_journal(app, &sessions) {
        eprintln!(
            "[desktop-clients] Could not persist session migration ({})",
            error.code
        );
    }
    Ok(sessions)
}

fn update_session_journal(
    app: &tauri::AppHandle,
    mutate: impl FnOnce(&mut Vec<cdp_launch::DesktopCdpSession>),
) -> Result<(), DesktopClientCommandError> {
    let _guard = SESSION_IO_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut sessions = read_session_journal(app)?;
    mutate(&mut sessions);
    write_session_journal(app, &sessions)
}

fn write_session_journal(
    app: &tauri::AppHandle,
    sessions: &[cdp_launch::DesktopCdpSession],
) -> Result<(), DesktopClientCommandError> {
    let path = session_journal_path(app)?;
    let parent = path.parent().ok_or_else(|| {
        DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            "Desktop client session journal path has no parent directory.",
        )
    })?;
    std::fs::create_dir_all(parent).map_err(|error| {
        DesktopClientCommandError::new(
            "config_unavailable",
            serde_json::json!({}),
            format!("Desktop client session journal directory could not be created: {error}"),
        )
    })?;
    let temporary = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(sessions).map_err(|error| {
        DesktopClientCommandError::new(
            "config_invalid",
            serde_json::json!({}),
            format!("Desktop client session journal could not be serialized: {error}"),
        )
    })?;
    std::fs::write(&temporary, bytes)
        .and_then(|_| std::fs::rename(&temporary, path))
        .map_err(|error| {
            DesktopClientCommandError::new(
                "config_unavailable",
                serde_json::json!({}),
                format!("Desktop client session journal could not be saved: {error}"),
            )
        })
}

fn record_managed_session(
    app: &tauri::AppHandle,
    result: &cdp_launch::LaunchResult,
) -> Result<(), DesktopClientCommandError> {
    if result.ownership != cdp_launch::SessionOwnership::Managed {
        return Ok(());
    }
    let session = cdp_launch::DesktopCdpSession {
        provider_id: result.provider_id.clone(),
        installation_id: result.installation_id.clone(),
        variant_id: result.variant_id.clone(),
        port: result.port,
        ownership: cdp_launch::SessionOwnership::Managed,
        executable_path: (!result.launched_path.as_os_str().is_empty()).then(|| {
            std::fs::canonicalize(&result.launched_path)
                .unwrap_or_else(|_| result.launched_path.clone())
        }),
    };
    update_session_journal(app, |journal| {
        journal.retain(|existing| !session_key_matches(existing, &session));
        journal.push(session);
    })
}

fn session_key_matches(
    left: &cdp_launch::DesktopCdpSession,
    right: &cdp_launch::DesktopCdpSession,
) -> bool {
    left.provider_id == right.provider_id
        && left.installation_id == right.installation_id
        && left.port == right.port
}

fn managed_session_path_matches(
    left: &cdp_launch::DesktopCdpSession,
    right: &cdp_launch::DesktopCdpSession,
) -> bool {
    // Automatic IDs survive updates. The ID alone must
    // not transfer ownership to a different executable that reuses the same port.
    if left.provider_id == cdp_launch::ProviderId::official_discord() {
        return match (&left.executable_path, &right.executable_path) {
            (Some(left), Some(right)) => cdp_launch::same_executable_path(left, right),
            _ => false,
        };
    }
    let _ = (left, right);
    true
}

fn session_matches_selection(
    session: &cdp_launch::DesktopCdpSession,
    selected_provider: &cdp_launch::ProviderId,
    selected_installation_id: Option<&cdp_launch::InstallationId>,
    selected_variant_id: Option<&cdp_launch::VariantId>,
) -> bool {
    session.provider_id == *selected_provider
        && selected_installation_id
            .is_none_or(|installation_id| session.installation_id.as_ref() == Some(installation_id))
        && selected_variant_id
            .is_none_or(|variant_id| session.variant_id.as_ref() == Some(variant_id))
}

fn find_managed_journal_session<'a>(
    journal: &'a [cdp_launch::DesktopCdpSession],
    detected: &cdp_launch::DesktopCdpSession,
) -> Result<Option<&'a cdp_launch::DesktopCdpSession>, ()> {
    let exact: Vec<_> = journal
        .iter()
        .filter(|managed| {
            session_key_matches(managed, detected)
                && managed_session_path_matches(managed, detected)
        })
        .collect();
    if !exact.is_empty() {
        return (exact.len() == 1)
            .then_some(exact.first().copied())
            .ok_or(());
    }
    // A manually added executable keeps its path ID, while discovery may use
    // an automatic installation ID for that exact same running executable.
    let by_path: Vec<_> = journal.iter().filter(|managed| {
        managed.provider_id == detected.provider_id && managed.port == detected.port
            && matches!((&managed.executable_path, &detected.executable_path), (Some(left), Some(right)) if cdp_launch::same_executable_path(left, right))
    }).collect();
    if !by_path.is_empty() {
        return if by_path.len() == 1 {
            Ok(Some(by_path[0]))
        } else {
            Err(())
        };
    }
    if detected.installation_id.is_some() {
        return Ok(None);
    }
    let fallback: Vec<_> = journal
        .iter()
        .filter(|managed| {
            managed.provider_id == detected.provider_id
                && managed.port == detected.port
                && managed_session_path_matches(managed, detected)
        })
        .collect();
    match fallback.as_slice() {
        [managed] => Ok(Some(managed)),
        [] => Ok(None),
        _ => Err(()),
    }
}

fn find_live_sessions_for_managed(
    detected: &[cdp_launch::DesktopCdpSession],
    managed: &cdp_launch::DesktopCdpSession,
) -> Vec<cdp_launch::DesktopCdpSession> {
    let exact: Vec<_> = detected
        .iter()
        .filter(|session| {
            session_key_matches(managed, session) && managed_session_path_matches(managed, session)
        })
        .cloned()
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    detected
        .iter()
        .filter(|session| {
            session.provider_id == managed.provider_id
                && session.port == managed.port
                && (session.installation_id.is_none()
                    || matches!((&managed.executable_path, &session.executable_path), (Some(left), Some(right)) if cdp_launch::same_executable_path(left, right)))
                && managed_session_path_matches(managed, session)
        })
        .cloned()
        .collect()
}

fn installation_with_running_path(
    mut installation: cdp_launch::ClientInstallation,
    running_path: &Path,
) -> cdp_launch::ClientInstallation {
    match &mut installation.launch_target {
        cdp_launch::LaunchTarget::Executable {
            path, working_dir, ..
        } => {
            *path = running_path.to_path_buf();
            if let Some(parent) = running_path.parent() {
                *working_dir = parent.to_path_buf();
            }
        }
        cdp_launch::LaunchTarget::MacBundle {
            executable_path, ..
        } => {
            *executable_path = running_path.to_path_buf();
        }
        cdp_launch::LaunchTarget::Flatpak { .. } => {}
    }
    installation
}

#[cfg(windows)]
fn windows_registry_vesktop_installations() -> Vec<cdp_launch::ClientInstallation> {
    let mut installs = Vec::new();
    for root in [
        windows_registry::CURRENT_USER,
        windows_registry::LOCAL_MACHINE,
    ] {
        for key_path in [
            "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            "Software\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        ] {
            let Ok(uninstall) = root.open(key_path) else {
                continue;
            };
            let Ok(keys) = uninstall.keys() else {
                continue;
            };
            for name in keys {
                let Ok(entry) = uninstall.open(&name) else {
                    continue;
                };
                if !entry
                    .get_string("DisplayName")
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .contains("vesktop")
                {
                    continue;
                }
                let location = entry.get_string("InstallLocation").unwrap_or_default();
                let icon = entry.get_string("DisplayIcon").unwrap_or_default();
                let icon = icon.trim_matches('"').split(',').next().unwrap_or("");
                let mut candidates = Vec::new();
                if !location.trim().is_empty() {
                    candidates.push(PathBuf::from(location).join("vesktop.exe"));
                }
                if !icon.trim().is_empty() {
                    candidates.push(PathBuf::from(icon));
                }
                for candidate in candidates {
                    let Ok(mut install) = cdp_launch::custom_executable_installation(
                        &cdp_launch::ProviderId::vesktop(),
                        candidate,
                    ) else {
                        continue;
                    };
                    if install.validation == cdp_launch::ValidationState::Valid {
                        install.source = cdp_launch::DiscoverySource::OsMetadata;
                        installs.push(install);
                        break;
                    }
                }
            }
        }
    }
    installs
}

#[cfg(test)]
mod tests {
    use super::*;
    use cdp_launch::{
        ClientCapabilities, ClientInstallation, DiscordChannel, DiscoverySource, InstallationId,
        LaunchOutcome, LaunchResult, LaunchSelector, LaunchTarget, ProviderId, SessionOwnership,
        ValidationState, VariantId,
    };

    #[test]
    fn automatic_history_compacts_and_persisted_aliases_preserve_user_choices() {
        let path = std::env::temp_dir().join(if cfg!(windows) {
            "alias-test/Discord.exe"
        } else {
            "alias-test/Discord"
        });
        let manual =
            cdp_launch::custom_executable_installation(&ProviderId::official_discord(), path)
                .unwrap();
        let mut old = manual.clone();
        old.source = DiscoverySource::StandardPath;
        old.id = InstallationId("old".into());
        let mut current = old.clone();
        current.id = InstallationId("current".into());
        let config = DesktopClientsConfig {
            version: 1,
            installations: vec![old.clone(), manual.clone()],
            selection: LaunchSelector::Installation {
                installation_id: old.id.clone(),
            },
            ..Default::default()
        };
        let reconciled = inventory::reconcile_config(config, |install| {
            Ok(Some(if install.source == DiscoverySource::User {
                install.clone()
            } else {
                current.clone()
            }))
        });
        let mut restored: DesktopClientsConfig =
            serde_json::from_value(serde_json::to_value(&reconciled).unwrap()).unwrap();
        assert_eq!(
            restored.resolve_selection(LaunchSelector::Installation {
                installation_id: old.id
            }),
            restored.selection
        );
        assert_eq!(restored.installations.len(), 2);
        restored
            .installation_aliases
            .insert(manual.id.clone(), current.id);
        let manual_choice = LaunchSelector::Installation {
            installation_id: manual.id,
        };
        assert_eq!(
            restored.resolve_selection(manual_choice.clone()),
            manual_choice
        );
    }

    #[test]
    fn config_migration_remains_readable_when_its_write_fails() {
        let root = std::env::temp_dir().join(format!("dqh-readonly-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("config.json");
        let executable = root.join(if cfg!(windows) {
            "Discord.exe"
        } else {
            "Discord"
        });
        let mut obsolete =
            cdp_launch::custom_executable_installation(&ProviderId::official_discord(), executable)
                .unwrap();
        obsolete.source = DiscoverySource::StandardPath;
        let original = DesktopClientsConfig {
            version: 1,
            installations: vec![obsolete],
            ..Default::default()
        };
        write_config_at(&path, &original).unwrap();
        // This creates a portable write failure without ACLs or platform-specific
        // assumptions about readonly files and directory rename permissions.
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        let current = load_config_at(&path).unwrap();
        assert!(current.installations.is_empty());
        assert!(current
            .discovery_issues
            .iter()
            .any(|issue| issue.code == "migration_not_saved"));
        assert_eq!(read_config_at(&path).unwrap().installations.len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn concurrent_config_edits_preserve_all_installations() {
        let root = std::env::temp_dir().join(format!("dqh-edits-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("config.json");
        let start = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|index| {
                let path = path.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    let executable = path.parent().unwrap().join(format!("{index}/vesktop.exe"));
                    let install = cdp_launch::custom_executable_installation(
                        &ProviderId::vesktop(),
                        executable,
                    )
                    .unwrap();
                    start.wait();
                    update_config_at(&path, |config| {
                        config.installations.push(install);
                        Ok(())
                    })
                    .unwrap();
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(read_config_at(&path).unwrap().installations.len(), 8);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manual_session_matches_discovery_by_exact_path_without_rewriting_its_id() {
        let managed = cdp_launch::DesktopCdpSession {
            provider_id: ProviderId::official_discord(),
            installation_id: Some(InstallationId("manual-path-id".into())),
            variant_id: Some(VariantId("stable".into())),
            port: 9223,
            ownership: SessionOwnership::Managed,
            executable_path: Some(std::env::temp_dir().join("manual-discord/Discord.exe")),
        };
        let mut discovered = managed.clone();
        discovered.installation_id = Some(InstallationId("automatic-root-id".into()));
        discovered.ownership = SessionOwnership::ExternalAttached;
        let journal = [managed.clone()];
        assert_eq!(
            find_managed_journal_session(&journal, &discovered).unwrap(),
            Some(&managed)
        );
        assert_eq!(
            find_live_sessions_for_managed(&[discovered.clone()], &managed),
            vec![discovered]
        );
        assert_eq!(journal[0].installation_id, managed.installation_id);
    }

    #[test]
    fn equibop_endpoint_reports_the_external_provider() {
        let probe = cdp_launch::DetailedCdpProbeResult {
            status: cdp_launch::CdpProbeStatus::DiscordReady {
                target_title: Some("Discord".into()),
            },
            port_listening: true,
            http_reachable: true,
            http_status: Some(200),
            response_parseable: true,
            targets: Vec::new(),
            runtime: Default::default(),
            selected_target: None,
        };
        let endpoint = endpoint_dto(9223, &probe, cdp_launch::CdpPortOwner::Equibop);
        let json = serde_json::to_value(endpoint).unwrap();
        assert_eq!(json["owner"], "equibop");
        assert_eq!(json["ownerProviderId"], "equicord.equibop");
    }

    #[test]
    fn switching_away_from_an_external_equibop_session_returns_a_conflict() {
        for provider_id in [ProviderId::official_discord(), ProviderId::vesktop()] {
            let error = resolve_conflicting_endpoint(
                &LaunchSelector::Provider {
                    provider_id,
                    variant_id: None,
                },
                &DesktopClientsConfig::default(),
                9223,
                cdp_launch::CdpPortOwner::Equibop,
            )
            .unwrap_err();
            assert_eq!(error.code, "endpoint_owner_conflict");
            assert_eq!(error.params["owner"], "equibop");
            assert_eq!(error.params["port"], 9223);
        }
    }

    #[test]
    fn readiness_error_preserves_diagnostic_context() {
        let error = DesktopClientCommandError::from(cdp_launch::LaunchError::ReadinessTimeout {
            port: 9223,
            timeout: std::time::Duration::from_secs(30),
            last_status: cdp_launch::CdpProbeStatus::CdpWithoutDiscordTarget,
            target_count: Some(3),
            discord_target_count: Some(2),
            main_renderer_found: Some(false),
        });
        let value = serde_json::to_value(error).unwrap();
        assert_eq!(value["code"], "cdp_readiness_timeout");
        assert_eq!(value["params"]["port"], 9223);
        assert_eq!(value["params"]["timeoutMs"], 30_000);
        assert_eq!(value["params"]["lastStatus"], "cdpWithoutDiscordTarget");
        assert_eq!(value["params"]["targetCount"], 3);
        assert_eq!(value["params"]["discordTargetCount"], 2);
        assert_eq!(value["params"]["mainRendererFound"], false);
    }

    #[test]
    fn generic_selection_uses_the_frontend_camel_case_contract() {
        let provider = serde_json::to_value(LaunchSelector::Provider {
            provider_id: ProviderId::vesktop(),
            variant_id: None,
        })
        .unwrap();
        let installation = serde_json::to_value(LaunchSelector::Installation {
            installation_id: InstallationId("vencord.vesktop:test".into()),
        })
        .unwrap();

        assert_eq!(provider["kind"], "provider");
        assert_eq!(provider["providerId"], "vencord.vesktop");
        assert!(provider.get("provider_id").is_none());
        assert_eq!(installation["installationId"], "vencord.vesktop:test");
    }

    #[test]
    fn launch_dto_keeps_legacy_fields_and_adds_real_identity() {
        let dto = DiscordCdpLaunchResultDto::from(LaunchResult {
            outcome: LaunchOutcome::Spawned,
            launched_path: PathBuf::from("C:\\Discord\\Discord.exe"),
            channel: DiscordChannel::Stable,
            port: 9223,
            pid: Some(1234),
            cdp_connected: true,
            provider_id: ProviderId::official_discord(),
            installation_id: Some(InstallationId("discord.official:test".into())),
            variant_id: Some(VariantId("stable".into())),
            ownership: SessionOwnership::Managed,
        });
        let value = serde_json::to_value(dto).unwrap();
        assert_eq!(value["launched_path"], "C:\\Discord\\Discord.exe");
        assert_eq!(value["cdp_connected"], true);
        assert_eq!(value["channel"], "stable");
        assert_eq!(value["providerId"], "discord.official");
        assert_eq!(value["ownership"], "managed");
    }

    #[test]
    fn inventory_dto_lists_each_official_channel_and_vesktop() {
        let installs = vec![
            cdp_launch::DiscordInstall {
                channel: DiscordChannel::Stable,
                executable_path: PathBuf::from("C:\\Discord\\Discord.exe"),
                working_dir: PathBuf::from("C:\\Discord"),
            },
            cdp_launch::DiscordInstall {
                channel: DiscordChannel::Canary,
                executable_path: PathBuf::from("C:\\DiscordCanary\\DiscordCanary.exe"),
                working_dir: PathBuf::from("C:\\DiscordCanary"),
            },
        ];
        let dto =
            desktop_client_inventory(&installs, true, false, true, [true, false, false], "none");
        assert!(
            dto.official_installed
                && dto.vesktop_installed
                && dto.stable_installed
                && dto.canary_installed
                && !dto.ptb_installed
        );
    }

    #[test]
    fn running_session_dto_keeps_the_frontend_json_contract() {
        let dto = RunningCdpSessionDto::from(cdp_launch::RunningCdpSession {
            channel: DiscordChannel::Ptb,
            port: 9333,
        });
        assert_eq!(
            serde_json::to_value(dto).unwrap(),
            serde_json::json!({ "channel": "ptb", "port": 9333 })
        );
    }

    #[test]
    fn provider_variant_selection_distinguishes_official_channels() {
        let session = cdp_launch::DesktopCdpSession {
            provider_id: ProviderId::official_discord(),
            installation_id: Some(InstallationId("discord.official:stable".into())),
            variant_id: Some(VariantId("stable".into())),
            port: 9223,
            ownership: SessionOwnership::ExternalAttached,
            executable_path: None,
        };

        assert!(session_matches_selection(
            &session,
            &ProviderId::official_discord(),
            None,
            Some(&VariantId("stable".into()))
        ));
        assert!(!session_matches_selection(
            &session,
            &ProviderId::official_discord(),
            None,
            Some(&VariantId("canary".into()))
        ));
    }

    #[test]
    fn provider_diagnostics_do_not_claim_an_exact_installation() {
        let installations = [ClientInstallation {
            id: InstallationId("vencord.vesktop:portable".into()),
            provider_id: ProviderId::vesktop(),
            variant_id: None,
            display_name: "Vesktop".into(),
            source: DiscoverySource::User,
            launch_target: LaunchTarget::Executable {
                path: PathBuf::from("/opt/vesktop"),
                working_dir: PathBuf::from("/opt"),
                prefix_args: Vec::new(),
            },
            capabilities: ClientCapabilities {
                cdp: true,
                local_token: false,
                restore_normal: true,
            },
            validation: ValidationState::Valid,
        }];
        let selector = LaunchSelector::Provider {
            provider_id: ProviderId::vesktop(),
            variant_id: None,
        };

        assert!(diagnostic_selected_installation(&selector, &installations).is_none());
        assert_eq!(
            diagnostic_selected_provider_and_variant(&selector, None),
            (Some(ProviderId::vesktop()), None)
        );

        let exact = LaunchSelector::Installation {
            installation_id: installations[0].id.clone(),
        };
        assert_eq!(
            diagnostic_selected_installation(&exact, &installations).map(|value| &value.id),
            Some(&installations[0].id)
        );
    }

    #[test]
    fn provider_variant_running_state_ignores_other_channels() {
        let stable = ClientProcessDto {
            provider_id: ProviderId::official_discord(),
            installation_id: InstallationId("discord.official:stable".into()),
            variant_id: Some(VariantId("stable".into())),
            executable_path: None,
            running: true,
        };
        let canary_selector = LaunchSelector::Provider {
            provider_id: ProviderId::official_discord(),
            variant_id: Some(VariantId("canary".into())),
        };

        assert!(!client_process_matches_selector(&stable, &canary_selector));
    }

    #[test]
    fn managed_session_fallback_hydrates_an_unknown_installation() {
        let managed = cdp_launch::DesktopCdpSession {
            provider_id: ProviderId::vesktop(),
            installation_id: Some(InstallationId("vencord.vesktop:portable".into())),
            variant_id: None,
            port: 9223,
            ownership: SessionOwnership::Managed,
            executable_path: Some(PathBuf::from("/old/vesktop")),
        };
        let detected = cdp_launch::DesktopCdpSession {
            provider_id: ProviderId::vesktop(),
            installation_id: None,
            variant_id: None,
            port: 9223,
            ownership: SessionOwnership::ExternalAttached,
            executable_path: Some(PathBuf::from("/moved/vesktop")),
        };

        let journal = [managed];
        let match_result = find_managed_journal_session(&journal, &detected)
            .unwrap()
            .expect("the journal should identify the moved managed session");
        assert_eq!(
            match_result.installation_id,
            Some(InstallationId("vencord.vesktop:portable".into()))
        );
    }

    #[test]
    fn restore_uses_the_current_running_executable_path() {
        let installation = ClientInstallation {
            id: InstallationId("vencord.vesktop:portable".into()),
            provider_id: ProviderId::vesktop(),
            variant_id: None,
            display_name: "Vesktop".into(),
            source: DiscoverySource::User,
            launch_target: LaunchTarget::Executable {
                path: PathBuf::from("/old/vesktop"),
                working_dir: PathBuf::from("/old"),
                prefix_args: Vec::new(),
            },
            capabilities: ClientCapabilities {
                cdp: true,
                local_token: false,
                restore_normal: true,
            },
            validation: ValidationState::Missing,
        };

        let updated = installation_with_running_path(installation, Path::new("/moved/vesktop"));
        let LaunchTarget::Executable {
            path, working_dir, ..
        } = updated.launch_target
        else {
            panic!("expected an executable launch target");
        };
        assert_eq!(path, PathBuf::from("/moved/vesktop"));
        assert_eq!(working_dir, PathBuf::from("/moved"));
    }
}
