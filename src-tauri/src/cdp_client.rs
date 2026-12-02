//! CDP (Chrome DevTools Protocol) client for communicating with Discord
//!
//! Discord client based on Electron (Chromium), supports CDP protocol.
//! After starting Discord with the --remote-debugging-port parameter, it can communicate with the client via WebSocket.

use anyhow::{Context, Result};
use discord_cdp_launch_core::{
    is_discord_target, list_cdp_targets, CdpListError, CdpRuntime, CdpTarget,
};
use futures_util::{future::join_all, SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};
use url::Url;
use zeroize::Zeroizing;

/// Default CDP debugging port
pub use discord_cdp_launch_core::DEFAULT_CDP_PORT;

/// Gate automation separately from read-only CDP connectivity. Discord's web
/// modules also exist inside unsupported wrappers such as Equibop.
pub async fn ensure_supported_automation_client(port: u16) -> Result<(), String> {
    supported_automation_endpoint(port).await.map(|_| ())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AutomationEndpointIdentity {
    browser_socket: String,
    user_agent: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct QuestCleanupSession {
    pub(crate) port: u16,
    endpoint: AutomationEndpointIdentity,
    owners: Vec<(u32, u64)>,
}

impl QuestCleanupSession {
    pub(crate) async fn capture(port: u16) -> Result<Self, String> {
        let endpoint = supported_automation_endpoint(port).await?;
        let owners = tauri::async_runtime::spawn_blocking(move || {
            discord_cdp_launch_core::cdp_diagnostic_processes(&[], None, port)
                .into_iter()
                .filter(|process| process.remote_debugging_port == Some(port))
                .filter(|process| {
                    discord_cdp_launch_core::process_owns_ipv4_listener(port, process.pid)
                })
                .map(|process| {
                    let started = process.process_start_id?;
                    process.provider_id?;
                    Some((process.pid, started))
                })
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default()
        });
        let owners = owners
            .await
            .map_err(|_| "Could not identify the CDP process")?;
        if owners.len() != 1 {
            return Err("Could not identify a single Discord CDP process. Close extra Discord clients and restart in CDP mode before starting this quest.".into());
        }
        if supported_automation_endpoint(port).await? != endpoint {
            return Err("The Discord CDP endpoint changed during quest startup. Try again.".into());
        }
        Ok(Self {
            port,
            endpoint,
            owners,
        })
    }

    pub(crate) async fn needs_cleanup(&self) -> Result<bool> {
        if self.is_original_endpoint().await {
            // An empty page list from the same browser confirms the renderer
            // is gone. A failed listing is inconclusive.
            if get_cdp_targets(self.port)
                .await
                .is_ok_and(|targets| targets.iter().all(|target| target.target_type != "page"))
                && self.is_original_endpoint().await
            {
                return Ok(false);
            }
            return Ok(true);
        }
        let owners = self.owners.clone();
        let gone = !owners.is_empty()
            && tauri::async_runtime::spawn_blocking(move || {
                owners.into_iter().all(|(pid, started)| {
                    discord_cdp_launch_core::process_instance_has_exited(pid, started)
                })
            })
            .await?;
        if gone {
            return Ok(false);
        }
        anyhow::bail!("The original Discord session may still be running, but its CDP endpoint could not be verified")
    }

    async fn is_original_endpoint(&self) -> bool {
        read_browser_metadata(self.port)
            .await
            .is_ok_and(|metadata| endpoint_identity(&metadata).as_ref() == Ok(&self.endpoint))
    }
}

async fn supported_automation_endpoint(port: u16) -> Result<AutomationEndpointIdentity, String> {
    let owner = tauri::async_runtime::spawn_blocking(move || {
        discord_cdp_launch_core::inspect_cdp_port_owner(port)
    })
    .await
    .map_err(|_| "Could not identify the CDP client".to_string())?;
    ensure_supported_automation_endpoint(port, owner).await
}

async fn ensure_supported_automation_endpoint(
    port: u16,
    owner: discord_cdp_launch_core::CdpPortOwner,
) -> Result<AutomationEndpointIdentity, String> {
    use discord_cdp_launch_core::CdpPortOwner;
    // A port argument is not proof that the process owns the listening socket:
    // Discord and an unsupported wrapper can both request the same port. Always
    // identify the responding endpoint, including for recognized process names.
    let metadata = read_browser_metadata(port).await?;
    let agent = metadata["User-Agent"].as_str().unwrap_or_default();
    let products: Vec<_> = agent
        .split_ascii_whitespace()
        .filter_map(|token| {
            token
                .split_once('/')
                .map(|(name, _)| name.to_ascii_lowercase())
        })
        .collect();
    if products.iter().any(|name| name == "equibop") {
        return Err(format!("Equibop is not currently supported for CDP quest automation (port {port}). Use official Discord or Vesktop. No quest code was injected."));
    }
    if owner != CdpPortOwner::Other
        && products
            .iter()
            .any(|name| name == "discord" || name == "vesktop")
    {
        return endpoint_identity(&metadata);
    }
    Err(format!("Unsupported CDP client on port {port}. Quest automation supports official Discord and Vesktop. This client could not be identified; no quest code was injected."))
}

fn endpoint_identity(metadata: &serde_json::Value) -> Result<AutomationEndpointIdentity, String> {
    let browser_socket = metadata["webSocketDebuggerUrl"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("CDP client metadata has no browser identity")?;
    Ok(AutomationEndpointIdentity {
        browser_socket: browser_socket.into(),
        user_agent: metadata["User-Agent"].as_str().unwrap_or_default().into(),
    })
}

const CDP_METADATA_MAX_BYTES: usize = 64 * 1024;

async fn read_browser_metadata(port: u16) -> Result<serde_json::Value, String> {
    let mut response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| format!("Could not inspect CDP client: {e}"))?
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| format!("Could not identify the client on CDP port {port}. Make sure Discord or Vesktop is running with CDP enabled."))?;
    let oversized =
        || format!("CDP client metadata exceeds the {CDP_METADATA_MAX_BYTES}-byte limit");
    if response
        .content_length()
        .is_some_and(|size| size > CDP_METADATA_MAX_BYTES as u64)
    {
        return Err(oversized());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("Could not read CDP client metadata: {e}"))?
    {
        if chunk.len() > CDP_METADATA_MAX_BYTES - body.len() {
            return Err(oversized());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| {
        format!("Invalid CDP client information on port {port}. Use official Discord or Vesktop.")
    })
}

/// SuperProperties result obtained via CDP
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpSuperProperties {
    pub base64: String,
    pub decoded: serde_json::Value,
    pub debug_info: crate::super_properties::DebugInfo,
}

/// CDP status
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpStatus {
    pub available: bool,
    pub connected: bool,
    pub target_title: Option<String>,
    pub error: Option<String>,
    pub runtime: CdpRuntime,
}

/// Result of executing JS on a specific CDP target.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpTargetExecutionResult {
    pub target_title: String,
    pub target_url: String,
    pub result: Option<String>,
    pub error: Option<String>,
}

/// Read-only snapshot of Discord's currently loaded game detector state.
///
/// The nested game values intentionally use `serde_json::Value` because
/// Discord's internal RunningGame schema changes independently of this app.
/// The CDP probe converts JavaScript `undefined` to the explicit string
/// `<undefined>` so the debug page can distinguish it from a missing key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpRunningGamesSnapshot {
    pub captured_at: u64,
    pub page_title: String,
    pub page_url: String,
    pub store_found: bool,
    pub store_path: Option<String>,
    pub native_module_found: bool,
    pub native_module_name: String,
    pub native_module_methods: Vec<String>,
    pub games: Vec<serde_json::Value>,
    pub visible_games: Vec<serde_json::Value>,
    #[serde(default)]
    pub visible_game: Option<serde_json::Value>,
    #[serde(default)]
    pub analytics_game: Option<serde_json::Value>,
    #[serde(default)]
    pub debug_game: Option<serde_json::Value>,
    #[serde(default)]
    pub store_views_diff: Option<serde_json::Value>,
    pub native_diagnostics: Vec<serde_json::Value>,
    pub errors: Vec<String>,
}

/// Captured Discord API request headers via CDP Network interception
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CdpCapturedHeaders {
    /// Total number of requests captured
    pub total_requests: usize,
    /// All captured requests with their URLs, methods, and headers
    pub requests: Vec<CapturedRequest>,
    /// Aggregated header key stats: header_name -> count
    pub header_key_counts: std::collections::HashMap<String, usize>,
    /// Aggregated header key-value stats: "header_name: value" -> count  
    /// (authorization values are redacted)
    pub header_kv_counts: std::collections::HashMap<String, usize>,
    /// Duration in seconds the capture ran
    pub capture_duration_secs: u64,
}

/// A single captured HTTP request
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedRequest {
    pub url: String,
    pub method: String,
    pub headers: std::collections::HashMap<String, String>,
}

/// Check if CDP port is available
pub async fn check_cdp_available(port: u16) -> CdpStatus {
    match tauri::async_runtime::spawn_blocking(move || {
        discord_cdp_launch_core::detailed_probe_cdp(port)
    })
    .await
    {
        Ok(probe) => CdpStatus {
            available: probe.response_parseable,
            connected: probe.selected_target.is_some(),
            target_title: probe.selected_target.map(|t| t.title),
            error: probe.runtime.reason_code.clone(),
            runtime: probe.runtime,
        },
        Err(_) => CdpStatus {
            available: false,
            connected: false,
            target_title: None,
            error: Some("cdp_probe_failed".into()),
            runtime: CdpRuntime::default(),
        },
    }
}

const CDP_TARGET_LIST_ATTEMPTS: u32 = 5;
const CDP_TARGET_LIST_BASE_DELAY_MS: u64 = 100;
const CDP_TARGET_LIST_MAX_DELAY_MS: u64 = 400;

/// Wait until the loopback CDP HTTP endpoint answers `/json`.
///
/// Uses the same proxy-free listing path as the Discord launcher. Transient
/// Windows RSTs (10054) and refused connections (10061) are retried.
pub async fn wait_for_cdp_targets(port: u16) -> Result<Vec<CdpTarget>> {
    get_cdp_targets(port).await
}

pub fn error_is_target_invalidated(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|source| source.to_string().contains("cdp_target_invalidated"))
}

pub fn error_is_cdp_endpoint_failure(error: &anyhow::Error) -> bool {
    error.chain().any(|source| {
        source.downcast_ref::<CdpListError>().is_some()
            || source.to_string().contains("CDP endpoint reset")
            || source.to_string().contains("CDP endpoint unreachable")
            || source
                .to_string()
                .contains("Failed to connect to CDP endpoint")
    })
}

#[cfg(test)]
fn is_transient_cdp_endpoint_error(error: &CdpListError) -> bool {
    error.is_transient()
}

fn cdp_target_list_retry_delay_ms(attempt: u32) -> u64 {
    (CDP_TARGET_LIST_BASE_DELAY_MS.saturating_mul(1 << attempt)).min(CDP_TARGET_LIST_MAX_DELAY_MS)
}

/// Get CDP target list via raw HTTP/1.1 to 127.0.0.1 — never a system proxy.
async fn get_cdp_targets(port: u16) -> Result<Vec<CdpTarget>> {
    let mut last_error = None;

    for attempt in 0..CDP_TARGET_LIST_ATTEMPTS {
        let listed = tokio::task::spawn_blocking(move || list_cdp_targets(port))
            .await
            .context("CDP target listing task failed")?;

        match listed {
            Ok(targets) => return Ok(targets),
            Err(error) if error.is_transient() && attempt + 1 < CDP_TARGET_LIST_ATTEMPTS => {
                last_error = Some(error);
                tokio::time::sleep(Duration::from_millis(cdp_target_list_retry_delay_ms(
                    attempt,
                )))
                .await;
            }
            Err(error) => {
                return Err(error).context("CDP endpoint reset / unreachable");
            }
        }
    }

    Err(last_error.expect("transient CDP listing exhausted retries"))
        .context("CDP endpoint reset / unreachable")
}

fn select_discord_targets(targets: &[CdpTarget]) -> Vec<&CdpTarget> {
    targets
        .iter()
        .filter(|t| is_discord_target(t) && t.web_socket_debugger_url.is_some())
        .collect()
}

#[derive(Clone)]
struct BoundDiscordTarget {
    port: u16,
    target: CdpTarget,
    generation: String,
}

tokio::task_local! {
    static TASK_TARGET: std::cell::RefCell<Option<BoundDiscordTarget>>;
    static TASK_DOCUMENTS: std::cell::RefCell<std::collections::HashMap<String, String>>;
    static TASK_CLEANUP_SESSION: QuestCleanupSession;
}

pub(crate) fn task_cleanup_session() -> Option<QuestCleanupSession> {
    TASK_CLEANUP_SESSION.try_with(Clone::clone).ok()
}

pub(crate) async fn with_quest_cleanup_session<T>(
    session: Option<QuestCleanupSession>,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let Some(session) = session else {
        return future.await;
    };
    let expected = session.clone();
    TASK_CLEANUP_SESSION
        .scope(
            session,
            with_pinned_discord_session(async move {
                if !expected.is_original_endpoint().await {
                    anyhow::bail!("cdp_target_invalidated: captured Discord endpoint changed");
                }
                pin_discord_target(expected.port).await?;
                if !expected.is_original_endpoint().await {
                    anyhow::bail!(
                        "cdp_target_invalidated: browser changed while binding the quest renderer"
                    );
                }
                future.await
            }),
        )
        .await
}

pub async fn with_pinned_discord_session<T, F: std::future::Future<Output = Result<T>>>(
    future: F,
) -> Result<T> {
    TASK_TARGET
        .scope(
            std::cell::RefCell::new(None),
            TASK_DOCUMENTS.scope(
                std::cell::RefCell::new(std::collections::HashMap::new()),
                async {
                    tokio::select! {
                        result = future => result,
                        failure = watch_pinned_documents() => Err(failure),
                    }
                },
            ),
        )
        .await
}

async fn watch_pinned_documents() -> anyhow::Error {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let bound = TASK_TARGET.with(|slot| slot.borrow().clone());
        let Some(bound) = bound else {
            continue;
        };
        if let Err(error) = get_primary_discord_target(bound.port).await {
            return error;
        }
        let documents = TASK_DOCUMENTS.with(|slot| slot.borrow().clone());
        for (ws_url, expected) in documents {
            match execute_js_via_ws(&ws_url, "String(performance.timeOrigin)", false, 2).await {
                Ok(actual) if actual == expected => {}
                _ => {
                    return anyhow::anyhow!(
                        "cdp_target_invalidated: activity target closed or reloaded"
                    )
                }
            }
        }
    }
}

pub(crate) struct VerifiedDiscordTarget {
    pub(crate) target: CdpTarget,
    pub(crate) generation: String,
}

/// Validate the client around selection of the exact renderer that will receive
/// automation. A browser replacement must not inherit an earlier port check.
pub(crate) async fn verify_primary_automation_target(port: u16) -> Result<VerifiedDiscordTarget> {
    let endpoint = supported_automation_endpoint(port)
        .await
        .map_err(anyhow::Error::msg)?;
    let target = verify_primary_discord_target(port).await?;
    let current = read_browser_metadata(port)
        .await
        .map_err(anyhow::Error::msg)?;
    if endpoint_identity(&current).map_err(anyhow::Error::msg)? != endpoint {
        anyhow::bail!(
            "cdp_target_invalidated: browser endpoint changed during automation preflight"
        );
    }
    Ok(target)
}

pub async fn pin_discord_target(port: u16) -> Result<()> {
    if TASK_TARGET
        .try_with(|slot| slot.borrow().is_some())
        .unwrap_or(false)
    {
        return Ok(());
    }
    let mut last_runtime = CdpRuntime::default();
    for attempt in 0..3 {
        let probe = tauri::async_runtime::spawn_blocking(move || {
            discord_cdp_launch_core::detailed_probe_cdp(port)
        })
        .await?;
        if let (Some(target), Some(generation)) = (
            probe.selected_target,
            probe.runtime.document_generation.clone(),
        ) {
            let _ = TASK_TARGET.try_with(|slot| {
                *slot.borrow_mut() = Some(BoundDiscordTarget {
                    port,
                    target,
                    generation,
                })
            });
            return Ok(());
        }
        last_runtime = probe.runtime;
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    anyhow::bail!(
        "cdp_runtime_unavailable: {:?} ({})",
        last_runtime.runtime_status,
        last_runtime
            .reason_code
            .unwrap_or_else(|| "no_candidate".into())
    )
}

pub async fn get_primary_discord_target(port: u16) -> Result<CdpTarget> {
    Ok(verify_primary_discord_target(port).await?.target)
}

pub(crate) async fn verify_primary_discord_target(port: u16) -> Result<VerifiedDiscordTarget> {
    let bound = TASK_TARGET
        .try_with(|slot| slot.borrow().clone())
        .ok()
        .flatten();
    if let Some(bound) = bound {
        if bound.port != port {
            anyhow::bail!("cdp_target_invalidated: port changed");
        }
        // A missing generation is inconclusive (for example a busy renderer or
        // handshake timeout). Retry the same target; never rediscover a replacement.
        for attempt in 0..3 {
            let target = bound.target.clone();
            let runtime = tauri::async_runtime::spawn_blocking(move || {
                discord_cdp_launch_core::verify_cdp_target(port, &target)
            })
            .await?;
            if let Some(generation) = runtime.document_generation.as_deref() {
                if generation != bound.generation.as_str() {
                    anyhow::bail!("cdp_target_invalidated: document reloaded");
                }
                if runtime.runtime_status == discord_cdp_launch_core::CdpRuntimeStatus::Ready {
                    return Ok(VerifiedDiscordTarget {
                        target: bound.target,
                        generation: bound.generation,
                    });
                }
            }
            if attempt < 2 {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        anyhow::bail!("cdp_target_invalidated: bound target remained unavailable after retries");
    }
    let probe = tauri::async_runtime::spawn_blocking(move || {
        discord_cdp_launch_core::detailed_probe_cdp(port)
    })
    .await?;
    let target = probe.selected_target.ok_or_else(|| {
        anyhow::anyhow!(
            "cdp_runtime_unavailable: {:?} ({})",
            probe.runtime.runtime_status,
            probe
                .runtime
                .reason_code
                .unwrap_or_else(|| "no_candidate".into())
        )
    })?;
    let generation = probe
        .runtime
        .document_generation
        .context("cdp_runtime_unavailable: missing document generation")?;
    Ok(VerifiedDiscordTarget { target, generation })
}

fn guard_document(code: &str, generation: &str) -> String {
    format!("(() => {{ if (String(performance.timeOrigin) !== {}) throw new Error('cdp_target_invalidated'); return ({}); }})()",
        serde_json::to_string(generation).unwrap(), code.trim().trim_end_matches(';'))
}

pub async fn bring_primary_discord_target_to_front(port: u16) -> Result<()> {
    use crate::logger::{log, LogCategory, LogLevel};

    let target = get_primary_discord_target(port).await?;
    let ws_url = target
        .web_socket_debugger_url
        .as_ref()
        .context("Target has no WebSocket URL")?;

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        &format!(
            "bring_primary_discord_target_to_front: target_url={}",
            target.url
        ),
        None,
    );

    bring_target_to_front_via_ws(ws_url, 5).await
}

pub async fn execute_js_via_primary_discord_target(
    port: u16,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
) -> Result<String> {
    let verified = verify_primary_discord_target(port).await?;
    execute_js_on_verified_discord_target(&verified, js_code, await_promise, timeout_secs).await
}

/// Execute against an already verified renderer, guarding its document before
/// evaluation. Callers can share one verification across a bounded operation.
pub(crate) async fn execute_js_on_verified_discord_target(
    verified: &VerifiedDiscordTarget,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
) -> Result<String> {
    use crate::logger::{log, LogCategory, LogLevel};
    let target = &verified.target;
    let ws_url = target
        .web_socket_debugger_url
        .as_ref()
        .context("Target has no WebSocket URL")?;

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        &format!(
            "execute_js_via_primary_discord_target: target_url={} await_promise={} timeout={}s code_len={}",
            target.url,
            await_promise,
            timeout_secs,
            js_code.len()
        ),
        None,
    );

    let guarded = guard_document(js_code, &verified.generation);
    execute_js_via_ws(ws_url, &guarded, await_promise, timeout_secs).await
}

const JS_READ_RUNNING_GAMES: &str = r###"
(async () => {
  const result = {
    captured_at: Date.now(),
    page_title: document.title || "",
    page_url: location.href || "",
    store_found: false,
    store_path: null,
    native_module_found: false,
    native_module_name: "discord_utils",
    native_module_methods: [],
    games: [],
    visible_games: [],
    native_diagnostics: [],
    errors: []
  };

  const serialize = (value, seen = new WeakSet(), depth = 0) => {
    if (value === undefined) return "<undefined>";
    if (value === null || typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
      return value;
    }
    if (typeof value === "bigint") return String(value);
    if (depth > 6) return "<max-depth>";
    if (typeof value === "object") {
      if (seen.has(value)) return "<circular>";
      seen.add(value);
      if (Array.isArray(value)) return value.map(item => serialize(item, seen, depth + 1));
      const output = {};
      for (const key of Object.keys(value)) {
        try { output[key] = serialize(value[key], seen, depth + 1); }
        catch (error) { output[key] = "<read-error: " + String(error) + ">"; }
      }
      return output;
    }
    return String(value);
  };

  try {
    const native = window.DiscordNative && window.DiscordNative.nativeModules;
    if (native && typeof native.requireModule === "function") {
      try {
        const utils = native.requireModule("discord_utils");
        if (utils) {
          result.native_module_found = true;
          result.native_module_methods = Object.keys(utils).sort();
          result._native_utils = utils;
        }
      } catch (error) {
        result.errors.push("discord_utils: " + String(error));
      }
    } else {
      result.errors.push("DiscordNative.nativeModules.requireModule is unavailable");
    }
  } catch (error) {
    result.errors.push("native module discovery: " + String(error));
  }

  try {
    const chunk = window.webpackChunkdiscord_app;
    if (!chunk) {
      result.errors.push("webpackChunkdiscord_app is unavailable");
    } else {
      // Discord's webpack jsonp hook calls the runtime callback with a secondary
      // require whose module cache is tiny and does not contain Flux stores.
      // The push() return value of `r => r` is the real __webpack_require__.
      const webpackRequire = chunk.push([[Symbol()], {}, r => r]);
      chunk.pop();
      const cache = webpackRequire && webpackRequire.c;
      if (!cache) {
        result.errors.push("webpack require cache is unavailable");
      } else {
        for (const [moduleId, moduleValue] of Object.entries(cache)) {
          const exp = moduleValue && moduleValue.exports;
          if (!exp) continue;
          let found = false;
          for (const key of Object.keys(exp)) {
            let store;
            try { store = exp[key]; } catch (_) { continue; }
            // i18n modules also export getRunningGames, but they return
            // {locale, ast} instead of an Array.
            if (typeof store?.getRunningGames !== "function") continue;
            let games;
            try { games = store.getRunningGames(); } catch (_) { continue; }
            if (!Array.isArray(games)) continue;
            result.store_found = true;
            result.store_path = "module[" + moduleId + "].exports." + key;
            result.games = serialize(games);
            try {
              if (typeof store.getVisibleRunningGames === "function") {
                const rawVisibleGames = serialize(store.getVisibleRunningGames());
                if (Array.isArray(rawVisibleGames)) result.visible_games = rawVisibleGames;
                else result.errors.push("getVisibleRunningGames returned a non-array value");
              }
            } catch (error) {
              result.errors.push("getVisibleRunningGames: " + String(error));
            }
            try { result.visible_game = serialize(store.getVisibleGame ? store.getVisibleGame() : null); }
            catch (error) { result.errors.push("getVisibleGame: " + String(error)); }
            try { result.analytics_game = serialize(store.getCurrentGameForAnalytics ? store.getCurrentGameForAnalytics() : null); }
            catch (error) { result.errors.push("getCurrentGameForAnalytics: " + String(error)); }
            try { result.debug_game = serialize(store.getDebugRunningGame ? store.getDebugRunningGame() : null); }
            catch (error) { result.errors.push("getDebugRunningGame: " + String(error)); }
            const runningIds = (Array.isArray(result.games) ? result.games : []).map(game => game && game.id);
            result.store_views_diff = {
              runningCount: runningIds.length,
              runningIds,
              visibleId: result.visible_game && result.visible_game.id ? result.visible_game.id : null,
              analyticsId: result.analytics_game && result.analytics_game.id ? result.analytics_game.id : null,
              debugId: result.debug_game && result.debug_game.id ? result.debug_game.id : null,
              visibleInRunning: !!(result.visible_game && result.visible_game.id && runningIds.some(id => String(id) === String(result.visible_game.id))),
              analyticsInRunning: !!(result.analytics_game && result.analytics_game.id && runningIds.some(id => String(id) === String(result.analytics_game.id)))
            };
            found = true;
            break;
          }
          if (found) break;
        }
        if (!result.store_found) result.errors.push("RunningGameStore is not loaded in the selected Discord target");
      }
    }
  } catch (error) {
    result.errors.push("RunningGameStore discovery: " + String(error));
  }

  const utils = result._native_utils;
  delete result._native_utils;
  const games = Array.isArray(result.games) ? result.games : [];
  if (utils && typeof utils.getExecutableFingerprintForProcess === "function") {
    // Start every fingerprint probe concurrently so a missing native callback
    // costs a single 2.5s fallback total instead of 2.5s per game; otherwise
    // several dead probes can exceed the CDP evaluation timeout and the whole
    // running-games snapshot is lost.
    const probes = games.map(game => {
      const pid = Number(game && game.pid);
      const diagnostic = { pid: Number.isFinite(pid) ? pid : null, fingerprint: "<unavailable>" };
      if (!Number.isInteger(pid) || pid <= 0) {
        diagnostic.error = "game.pid is not a positive integer";
        return { diagnostic, promise: null };
      }
      const promise = new Promise(resolve => {
        let settled = false;
        const finish = value => {
          if (settled) return;
          settled = true;
          resolve(typeof value === "string" ? value : serialize(value));
        };
        try {
          utils.getExecutableFingerprintForProcess(pid, finish);
          setTimeout(() => finish("<timeout>"), 2500);
        } catch (error) {
          finish("<error: " + String(error) + ">");
        }
      });
      return { diagnostic, promise };
    });
    for (const probe of probes) {
      const diagnostic = probe.diagnostic;
      if (probe.promise) {
        try {
          diagnostic.fingerprint = await probe.promise;
          diagnostic.length = typeof diagnostic.fingerprint === "string" ? diagnostic.fingerprint.length : null;
        } catch (error) {
          diagnostic.error = String(error);
        }
      }
      result.native_diagnostics.push(diagnostic);
    }
  } else if (games.length > 0) {
    result.errors.push("discord_utils.getExecutableFingerprintForProcess is unavailable");
  }

  return JSON.stringify(result);
})()
"###;

/// Read the currently loaded Discord game detector state without changing the
/// client, its stores, callbacks, or network state.
pub async fn fetch_running_games_via_cdp(port: u16) -> Result<CdpRunningGamesSnapshot> {
    let raw = execute_js_via_primary_discord_target(port, JS_READ_RUNNING_GAMES, true, 10).await?;
    serde_json::from_str(&raw).context("Failed to parse Discord running-games snapshot")
}

/// Capture Discord API request headers via CDP Network interception.
///
/// Enables CDP Network domain, listens for ALL outgoing requests for `duration_secs`,
/// and collects all headers with statistics.
pub async fn capture_discord_headers_via_cdp(
    port: u16,
    duration_secs: u64,
) -> Result<CdpCapturedHeaders> {
    use crate::logger::{log, LogCategory, LogLevel};
    use std::collections::HashMap;

    let duration_secs = duration_secs.clamp(5, 120);

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "Capturing all request headers via CDP Network on port {} for {}s",
            port, duration_secs
        ),
        None,
    );

    let target = get_primary_discord_target(port).await?;
    let ws_url = target
        .web_socket_debugger_url
        .as_ref()
        .context("Target has no WebSocket URL")?;

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        &format!("Connecting to CDP target: {}", target.title),
        None,
    );

    let (ws_stream, _) = connect_async(ws_url)
        .await
        .context("Failed to connect to CDP WebSocket")?;
    let (mut write, mut read) = ws_stream.split();

    // Enable Network domain
    let enable_request = serde_json::json!({
        "id": 1,
        "method": "Network.enable",
        "params": {}
    });
    write
        .send(Message::Text(enable_request.to_string().into()))
        .await
        .context("Failed to send Network.enable")?;

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        "Network.enable sent, collecting all requests...",
        None,
    );

    let mut requests: Vec<CapturedRequest> = Vec::new();
    let mut header_key_counts: HashMap<String, usize> = HashMap::new();
    let mut header_kv_counts: HashMap<String, usize> = HashMap::new();

    // Sensitive headers whose values should be redacted in kv stats
    let redact_values = ["authorization", "cookie", "set-cookie"];

    // Collect for the specified duration
    let _ = tokio::time::timeout(Duration::from_secs(duration_secs), async {
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    let json = match serde_json::from_str::<serde_json::Value>(&text) {
                        Ok(j) => j,
                        Err(_) => continue,
                    };

                    if json.get("method").and_then(|v| v.as_str())
                        != Some("Network.requestWillBeSent")
                    {
                        continue;
                    }

                    let params = match json.get("params") {
                        Some(p) => p,
                        None => continue,
                    };
                    let request = match params.get("request") {
                        Some(r) => r,
                        None => continue,
                    };
                    let url = request
                        .get("url")
                        .and_then(|u| u.as_str())
                        .unwrap_or("")
                        .to_string();
                    let method = request
                        .get("method")
                        .and_then(|m| m.as_str())
                        .unwrap_or("GET")
                        .to_string();

                    let headers_obj = match request.get("headers").and_then(|h| h.as_object()) {
                        Some(h) => h,
                        None => continue,
                    };

                    let mut req_headers: HashMap<String, String> = HashMap::new();

                    for (key, value) in headers_obj {
                        let val_str = value.as_str().unwrap_or("").to_string();
                        let key_lower = key.to_lowercase();

                        // Count header key occurrence
                        *header_key_counts.entry(key_lower.clone()).or_insert(0) += 1;

                        // Fully redact sensitive values
                        let display_val = if redact_values.contains(&key_lower.as_str()) {
                            "[redacted]".to_string()
                        } else {
                            val_str.clone()
                        };

                        // Count header key-value occurrence
                        let kv_key = format!("{}: {}", key_lower, display_val);
                        *header_kv_counts.entry(kv_key).or_insert(0) += 1;

                        // Store in per-request headers
                        req_headers.insert(key_lower, display_val);
                    }

                    requests.push(CapturedRequest {
                        url,
                        method,
                        headers: req_headers,
                    });
                }
                Err(e) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("WebSocket error during capture: {}", e),
                        None,
                    );
                    break;
                }
                _ => continue,
            }
        }
    })
    .await;

    // Disable Network domain and close connection
    let disable_request = serde_json::json!({
        "id": 2,
        "method": "Network.disable",
        "params": {}
    });
    let _ = write
        .send(Message::Text(disable_request.to_string().into()))
        .await;
    let _ = write.close().await;

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!(
            "Capture complete. {} requests collected in {}s",
            requests.len(),
            duration_secs
        ),
        None,
    );

    Ok(CdpCapturedHeaders {
        total_requests: requests.len(),
        requests,
        header_key_counts,
        header_kv_counts,
        capture_duration_secs: duration_secs,
    })
}

/// An authenticated Discord session captured over CDP.
///
/// Capturing the raw `Authorization` token is the whole point of this type, so
/// it is deliberately hard to leak: it does **not** implement `Serialize`, its
/// `Debug` redacts the token, and the token is zeroized on drop. It never
/// crosses the Tauri IPC boundary — `auto_login_via_cdp` returns only the
/// resolved `DiscordUser`.
pub struct CapturedDiscordSession {
    /// Bearer/user token from a Discord API request's `Authorization` header.
    pub authorization: Zeroizing<String>,
    /// `x-super-properties` (base64) from the same request, when present.
    pub super_properties: Option<String>,
}

impl std::fmt::Debug for CapturedDiscordSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturedDiscordSession")
            .field("authorization", &"[redacted]")
            .field(
                "super_properties",
                &self.super_properties.as_ref().map(|_| "[present]"),
            )
            .finish()
    }
}

/// Read the current Discord session from the client's in-memory auth store.
///
/// Discord's webpack export shape changes frequently, so inspect the root
/// export, its default export, and its named exports. The value travels only
/// over the loopback CDP WebSocket into Rust; it is never returned across Tauri
/// IPC or logged. Natural Network events remain the fallback if no compatible
/// auth store is found.
const JS_READ_AUTH_TOKEN: &str = r#"
(() => {
    try {
        if (typeof window === "undefined" || !window.webpackChunkdiscord_app) {
            return "";
        }
        const req = webpackChunkdiscord_app.push([[Symbol()], {}, r => r]);
        webpackChunkdiscord_app.pop();
        for (const m of Object.values(req.c)) {
            try {
                const root = m && m.exports;
                const candidates = [
                    root,
                    root && root.default,
                    ...(root && typeof root === "object" ? Object.values(root) : [])
                ];
                for (const candidate of candidates) {
                    if (!candidate || typeof candidate.getToken !== "function") continue;
                    const token = candidate.getToken();
                    if (typeof token === "string" && token.length > 20) return token;
                }
            } catch (e) { /* keep scanning */ }
        }
        return "";
    } catch (e) {
        return "";
    }
})()
"#;

const AUTH_TOKEN_EVALUATION_ID: u64 = 2;

/// Extract a non-empty string from our `Runtime.evaluate` response. Responses
/// to every other CDP command/event are ignored. The caller immediately wraps
/// the value in `Zeroizing` so it cannot leak through allocator reuse.
fn extract_auth_from_runtime_response(text: &str) -> Option<Zeroizing<String>> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    if json.get("id").and_then(|value| value.as_u64()) != Some(AUTH_TOKEN_EVALUATION_ID) {
        return None;
    }
    let token = json.get("result")?.get("result")?.get("value")?.as_str()?;
    if token.len() <= 20 || token == "undefined" {
        return None;
    }
    Some(Zeroizing::new(token.to_string()))
}

/// Case-insensitive header lookup that rejects empty / `undefined` values.
fn cdp_header_value(
    headers: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Option<String> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| value.as_str())
        .map(str::to_string)
        .filter(|value| !value.is_empty() && value != "undefined")
}

/// True only for first-party Discord REST API requests (`https://<discord
/// host>/api/...`), excluding CDN and webhook URLs, so we never treat an
/// unrelated bearer token as the client's session.
fn is_discord_api_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let is_api_host = matches!(
        host.to_ascii_lowercase().as_str(),
        "discord.com" | "www.discord.com" | "canary.discord.com" | "ptb.discord.com"
    );
    if !is_api_host {
        return false;
    }
    let path = parsed.path();
    path.starts_with("/api/") && !path.starts_with("/api/webhooks") && !path.contains("/webhooks/")
}

/// Correlation state for the two CDP events that together describe one request.
///
/// Chromium emits `Network.requestWillBeSent` (which carries the URL) and
/// `Network.requestWillBeSentExtraInfo` (which carries the real, on-the-wire
/// header set) from different layers, with **no ordering guarantee** between
/// them. So ExtraInfo headers seen before their counterpart are buffered by
/// `requestId` and reconciled once the URL classification arrives.
#[derive(Default)]
struct CdpAuthCorrelator {
    /// `requestId` → whether it is a first-party Discord API request.
    classified: std::collections::HashMap<String, bool>,
    /// `requestId` → headers from an ExtraInfo event whose `requestWillBeSent`
    /// hasn't been seen yet.
    unmatched_extra_info: std::collections::HashMap<String, (Zeroizing<String>, Option<String>)>,
}

/// Cap on buffered, still-unclassified ExtraInfo headers. A capture window is a
/// few seconds long, so this is only a guard against a pathologically chatty
/// client; hitting it just means we fall back to the in-order path.
const MAX_UNMATCHED_EXTRA_INFO: usize = 256;

/// Cap on remembered request classifications. Correlation only matters between
/// an event pair that arrives back to back, so dropping the oldest generation
/// wholesale costs nothing in practice and keeps the map bounded however long
/// the capture window runs.
const MAX_CLASSIFIED_REQUESTS: usize = 1024;

/// Pull an `(authorization, super_properties)` pair out of a single CDP Network
/// event, correlating `...ExtraInfo` events back to a known Discord API request
/// by `requestId` regardless of which of the two events arrives first.
///
/// The authorization value stays inside `Zeroizing` end to end so the captured
/// session token is never left in a plain `String` the allocator can hand out
/// again — see [`CapturedDiscordSession`].
fn extract_auth_from_cdp_event(
    text: &str,
    state: &mut CdpAuthCorrelator,
) -> Option<(Zeroizing<String>, Option<String>)> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let method = json.get("method").and_then(|v| v.as_str())?;
    let params = json.get("params")?;

    match method {
        "Network.requestWillBeSent" => {
            let request_id = params
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let request = params.get("request")?;
            let url = request.get("url").and_then(|u| u.as_str()).unwrap_or("");
            let is_api = is_discord_api_url(url);

            let buffered = if request_id.is_empty() {
                None
            } else {
                if state.classified.len() >= MAX_CLASSIFIED_REQUESTS {
                    state.classified.clear();
                }
                state.classified.insert(request_id.to_string(), is_api);
                state.unmatched_extra_info.remove(request_id)
            };

            if !is_api {
                return None;
            }

            // The request's own header map often omits `authorization`; that is
            // exactly what ExtraInfo exists for, so fall back to the buffer.
            if let Some(headers) = request.get("headers").and_then(|h| h.as_object()) {
                if let Some(authorization) = cdp_header_value(headers, "authorization") {
                    return Some((
                        Zeroizing::new(authorization),
                        cdp_header_value(headers, "x-super-properties"),
                    ));
                }
            }

            buffered
        }
        "Network.requestWillBeSentExtraInfo" => {
            let request_id = params.get("requestId").and_then(|v| v.as_str())?;
            let headers = params.get("headers")?.as_object()?;
            let authorization = cdp_header_value(headers, "authorization")?;
            let super_properties = cdp_header_value(headers, "x-super-properties");

            match state.classified.get(request_id) {
                Some(true) => Some((Zeroizing::new(authorization), super_properties)),
                // Known non-API request: drop the headers, never buffer them.
                Some(false) => None,
                // Arrived first — hold on to it until the URL is classified.
                None => {
                    if state.unmatched_extra_info.len() < MAX_UNMATCHED_EXTRA_INFO {
                        state.unmatched_extra_info.insert(
                            request_id.to_string(),
                            (Zeroizing::new(authorization), super_properties),
                        );
                    }
                    None
                }
            }
        }
        _ => None,
    }
}

/// Capture the currently logged-in Discord session over CDP.
///
/// Enables the Network domain on the primary Discord target and watches for a
/// first-party authenticated API request. For idle clients, a Runtime query
/// reads Discord's in-memory auth store over the same loopback WebSocket. The
/// raw token never leaves Rust; callers validate it and keep it in the API
/// client only.
pub async fn capture_discord_auth_via_cdp(
    port: u16,
    timeout: Duration,
) -> Result<CapturedDiscordSession> {
    use crate::logger::{log, LogCategory, LogLevel};

    let target = get_primary_discord_target(port).await?;
    let ws_url = target
        .web_socket_debugger_url
        .as_ref()
        .context("Target has no WebSocket URL")?;

    log(
        LogLevel::Info,
        LogCategory::TokenExtraction,
        &format!("CDP auto-login: connecting to target '{}'", target.title),
        None,
    );

    let (ws_stream, _) = connect_async(ws_url)
        .await
        .context("Failed to connect to CDP WebSocket")?;
    let (mut write, mut read) = ws_stream.split();

    write
        .send(Message::Text(
            serde_json::json!({ "id": 1, "method": "Network.enable", "params": {} })
                .to_string()
                .into(),
        ))
        .await
        .context("Failed to send Network.enable")?;

    // An idle Discord client may not emit any REST request during the capture
    // window. Query its in-memory auth store immediately; Network events below
    // remain a compatibility fallback for future webpack changes.
    write
        .send(Message::Text(
            serde_json::json!({
                "id": AUTH_TOKEN_EVALUATION_ID,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": JS_READ_AUTH_TOKEN,
                    "returnByValue": true,
                    "awaitPromise": false
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .context("Failed to query Discord auth state over CDP")?;

    let mut correlator = CdpAuthCorrelator::default();

    let outcome = tokio::time::timeout(timeout, async {
        while let Some(msg) = read.next().await {
            let text = match msg {
                Ok(Message::Text(text)) => text,
                Ok(_) => continue,
                Err(error) => {
                    log(
                        LogLevel::Warn,
                        LogCategory::TokenExtraction,
                        &format!("CDP auto-login WebSocket receive failed: {error}"),
                        None,
                    );
                    break;
                }
            };
            if let Some(authorization) = extract_auth_from_runtime_response(&text) {
                return Some((authorization, None));
            }
            if let Some(found) = extract_auth_from_cdp_event(&text, &mut correlator) {
                return Some(found);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    // Best-effort teardown — disable the Network domain and close cleanly.
    let _ = write
        .send(Message::Text(
            serde_json::json!({ "id": 3, "method": "Network.disable", "params": {} })
                .to_string()
                .into(),
        ))
        .await;
    let _ = write.close().await;

    match outcome {
        Some((authorization, super_properties)) => {
            log(
                LogLevel::Info,
                LogCategory::TokenExtraction,
                "CDP auto-login: captured an authenticated Discord API request",
                None,
            );
            Ok(CapturedDiscordSession {
                authorization,
                super_properties,
            })
        }
        None => anyhow::bail!(
            "No authenticated Discord API request was observed over CDP before the timeout. \
             Make sure Discord is running with CDP enabled and you are logged in."
        ),
    }
}

/// Execute JS on every Discord-like CDP page target.
///
/// This is used for best-effort cleanup, ensuring spoof state is removed even when
/// Discord exposes multiple page targets and the "active" one changes between calls.
pub(crate) async fn execute_js_via_discord_targets(
    port: u16,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
    session: Option<&QuestCleanupSession>,
) -> Result<Vec<CdpTargetExecutionResult>> {
    use crate::logger::{log, LogCategory, LogLevel};

    let targets = get_cdp_targets(port).await?;
    if let Some(session) = session {
        if !session.is_original_endpoint().await {
            anyhow::bail!("The Discord browser changed before cleanup");
        }
    }

    let selected_targets: Vec<_> = select_discord_targets(&targets)
        .into_iter()
        .filter(|target| {
            target
                .web_socket_debugger_url
                .as_deref()
                .is_some_and(|url| discord_cdp_launch_core::is_loopback_cdp_websocket(port, url))
        })
        .collect();

    if selected_targets.is_empty() {
        anyhow::bail!("No CDP page targets found");
    }

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        &format!(
            "execute_js_via_all_discord_targets: running on {} target(s)",
            selected_targets.len()
        ),
        None,
    );

    // Execute all target evaluations concurrently. Each task still respects per-target
    // timeout via execute_js_via_ws().
    let tasks = selected_targets.into_iter().map(|target| async move {
        let mut item = CdpTargetExecutionResult {
            target_title: target.title.clone(),
            target_url: target.url.clone(),
            result: None,
            error: None,
        };

        if let Some(ws_url) = target.web_socket_debugger_url.as_ref() {
            match execute_js_via_ws(ws_url, js_code, await_promise, timeout_secs).await {
                Ok(result) => item.result = Some(result),
                Err(e) => item.error = Some(e.to_string()),
            }
        } else {
            item.error = Some("Target has no WebSocket URL".to_string());
        }

        item
    });

    let results = join_all(tasks).await;

    Ok(results)
}

fn activity_target_host(target: &CdpTarget) -> Option<String> {
    reqwest::Url::parse(&target.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
}

fn activity_target_application_id(target: &CdpTarget) -> Option<String> {
    let host = activity_target_host(target)?;
    host.strip_suffix(".discordsays.com")
        .filter(|prefix| !prefix.is_empty())
        .map(str::to_owned)
}

fn describe_activity_host_for_log(host: &str) -> String {
    if let Some(application_id) = host.strip_suffix(".discordsays.com") {
        if !application_id.is_empty() && application_id.chars().all(|value| value.is_ascii_digit())
        {
            return format!(
                "{}.discordsays.com",
                crate::logger::sanitize_user_id(application_id)
            );
        }
    }

    host.to_string()
}

fn is_activity_target(target: &CdpTarget) -> bool {
    let is_activity_host = activity_target_host(target)
        .map(|host| host == "discordsays.com" || host.ends_with(".discordsays.com"))
        .unwrap_or(false);

    (target.target_type == "iframe" || target.target_type == "page")
        && is_activity_host
        && target.web_socket_debugger_url.is_some()
}

fn is_activity_iframe_target(target: &CdpTarget) -> bool {
    target.target_type == "iframe"
}

fn describe_activity_targets(targets: &[CdpTarget]) -> String {
    if targets.is_empty() {
        return "none".to_string();
    }

    targets
        .iter()
        .map(|target| {
            let host = activity_target_host(target).unwrap_or_else(|| "unknown-host".to_string());
            format!(
                "{} ({})",
                describe_activity_host_for_log(&host),
                target.target_type
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Find the activity iframe CDP target (discordsays.com).
#[allow(dead_code)]
pub async fn find_activity_iframe_target(port: u16) -> Result<CdpTarget> {
    find_activity_iframe_target_for_application(port, None).await
}

/// Find the activity iframe CDP target for a specific Discord application.
pub async fn find_activity_iframe_target_for_application(
    port: u16,
    application_id: Option<&str>,
) -> Result<CdpTarget> {
    use crate::logger::{log, LogCategory, LogLevel};

    let targets = get_cdp_targets(port).await?;

    let activity_targets = targets
        .into_iter()
        .filter(is_activity_target)
        .collect::<Vec<_>>();

    if activity_targets.is_empty() {
        anyhow::bail!(
            "No activity iframe target found. Make sure the Activity is launched in Discord."
        );
    }

    let requested_application_id = application_id
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if let Some(app_id) = requested_application_id {
        let app_id_hint = crate::logger::sanitize_user_id(app_id);
        let matching_targets = activity_targets
            .iter()
            .filter(|target| activity_target_application_id(target).as_deref() == Some(app_id))
            .cloned()
            .collect::<Vec<_>>();

        if !matching_targets.is_empty() {
            if let Some(target) = matching_targets
                .iter()
                .find(|target| is_activity_iframe_target(target))
            {
                return Ok(target.clone());
            }

            // Fall back to any matching activity target (e.g. page type)
            // since some valid activities load as page targets, not iframes.
            if let Some(target) = matching_targets.first() {
                return Ok(target.clone());
            }

            anyhow::bail!(
                "No activity target matched application_id_hint={}. Found matching activity targets: {}",
                app_id_hint,
                describe_activity_targets(&matching_targets)
            );
        }

        anyhow::bail!(
            "No activity iframe target matched application_id_hint={}. Found activity targets: {}",
            app_id_hint,
            describe_activity_targets(&activity_targets)
        );
    }

    let iframe_targets = activity_targets
        .iter()
        .filter(|target| is_activity_iframe_target(target))
        .collect::<Vec<_>>();

    if let Some(target) = iframe_targets.first() {
        if activity_targets.len() > 1 {
            log(
                LogLevel::Warn,
                LogCategory::TokenExtraction,
                &format!(
                    "Multiple activity targets found with no application_id_hint; defaulting to first iframe target. activity_targets={}",
                    describe_activity_targets(&activity_targets)
                ),
                None,
            );
        }
        return Ok((*target).clone());
    }

    if activity_targets.len() > 1 {
        log(
            LogLevel::Warn,
            LogCategory::TokenExtraction,
            &format!(
                "Multiple non-iframe activity targets found with no application_id_hint; defaulting to first target. activity_targets={}",
                describe_activity_targets(&activity_targets)
            ),
            None,
        );
    }

    Ok(activity_targets[0].clone())
}

/// Execute JavaScript on a specific CDP target via its WebSocket URL.
pub async fn execute_js_on_target(
    ws_url: &str,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
) -> Result<String> {
    let bound = TASK_TARGET
        .try_with(|slot| slot.borrow().clone())
        .ok()
        .flatten();
    if let Some(bound) = bound {
        get_primary_discord_target(bound.port).await?;
        let generation = TASK_DOCUMENTS.with(|slot| slot.borrow().get(ws_url).cloned());
        let generation = match generation {
            Some(value) => value,
            None => {
                let value =
                    execute_js_via_ws(ws_url, "String(performance.timeOrigin)", false, 2).await?;
                TASK_DOCUMENTS.with(|slot| slot.borrow_mut().insert(ws_url.into(), value.clone()));
                value
            }
        };
        return execute_js_via_ws(
            ws_url,
            &guard_document(js_code, &generation),
            await_promise,
            timeout_secs,
        )
        .await;
    }
    execute_js_via_ws(ws_url, js_code, await_promise, timeout_secs).await
}

fn cdp_evaluation_socket_error(error: tokio_tungstenite::tungstenite::Error) -> anyhow::Error {
    use tokio_tungstenite::tungstenite::{error::ProtocolError, Error};
    let disconnected = matches!(
        &error,
        Error::ConnectionClosed
            | Error::AlreadyClosed
            | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)
            | Error::Protocol(ProtocolError::HandshakeIncomplete)
    ) || matches!(&error, Error::Io(io) if matches!(io.kind(),
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::BrokenPipe));
    let error = anyhow::Error::new(error);
    if disconnected {
        error.context("cdp_target_invalidated: WebSocket disconnected during evaluation")
    } else {
        error.context("CDP WebSocket error")
    }
}

async fn execute_js_via_ws(
    ws_url: &str,
    js_code: &str,
    await_promise: bool,
    timeout_secs: u64,
) -> Result<String> {
    use crate::logger::{log, LogCategory, LogLevel};

    let (ws_stream, _) =
        tokio::time::timeout(Duration::from_secs(timeout_secs), connect_async(ws_url))
            .await
            .context("CDP WebSocket connection timed out")?
            .map_err(cdp_evaluation_socket_error)
            .context("Failed to connect to CDP WebSocket")?;
    let (mut write, mut read) = ws_stream.split();

    let request = serde_json::json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {
            "expression": js_code,
            "returnByValue": true,
            "awaitPromise": await_promise
        }
    });

    tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        write.send(Message::Text(request.to_string().into())),
    )
    .await
    .context("CDP request send timed out")?
    .map_err(cdp_evaluation_socket_error)
    .context("Failed to send CDP request")?;

    let response = tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                        if json.get("id") == Some(&serde_json::json!(1)) {
                            return Ok(json);
                        }
                    }
                }
                Ok(Message::Ping(payload)) => {
                    write
                        .send(Message::Pong(payload))
                        .await
                        .map_err(cdp_evaluation_socket_error)?;
                }
                Ok(Message::Close(_)) => {
                    return Err(anyhow::anyhow!(
                        "cdp_target_invalidated: target closed during evaluation"
                    ))
                }
                Ok(_) => continue,
                Err(e) => return Err(cdp_evaluation_socket_error(e)),
            }
        }
        Err(anyhow::anyhow!(
            "cdp_target_invalidated: WebSocket stream ended during evaluation"
        ))
    })
    .await
    .context(format!("CDP request timed out ({}s)", timeout_secs))??;

    let _ = tokio::time::timeout(Duration::from_millis(200), write.close()).await;

    // Check for CDP-level errors (e.g., method not found, invalid params)
    if let Some(error) = response.get("error") {
        let code = error.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
        let message = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("Unknown CDP error");
        anyhow::bail!("CDP error (code {}): {}", code, message);
    }

    // Extract the result value from the CDP response
    // For successful evaluations: response.result.result.value (string)
    // For exceptions: response.result.exceptionDetails
    if let Some(exception) = response
        .get("result")
        .and_then(|r| r.get("exceptionDetails"))
    {
        if exception
            .pointer("/exception/description")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|description| description.contains("cdp_target_invalidated"))
        {
            anyhow::bail!("cdp_target_invalidated: document changed before execution");
        }
        let text = exception
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("Unknown JS exception");
        anyhow::bail!("JavaScript exception: {}", text);
    }

    let result_value = response
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| {
            // Handle both string values and other types
            if let Some(s) = r.get("value").and_then(|v| v.as_str()) {
                Some(s.to_string())
            } else if let Some(v) = r.get("value") {
                // If value is not a string (e.g., object with returnByValue), serialize it
                Some(v.to_string())
            } else {
                // No value field — check if type is "undefined"
                let rtype = r.get("type").and_then(|t| t.as_str()).unwrap_or("");
                log(
                    LogLevel::Warn,
                    LogCategory::TokenExtraction,
                    &format!(
                        "CDP result has no value field. type={}, full result: {}",
                        rtype,
                        serde_json::to_string(r).unwrap_or_default()
                    ),
                    None,
                );
                None
            }
        })
        .unwrap_or_default();

    log(
        LogLevel::Debug,
        LogCategory::TokenExtraction,
        &format!(
            "execute_js_via_cdp result: {}...",
            result_value.chars().take(200).collect::<String>()
        ),
        None,
    );

    Ok(result_value)
}

async fn bring_target_to_front_via_ws(ws_url: &str, timeout_secs: u64) -> Result<()> {
    let (ws_stream, _) = connect_async(ws_url)
        .await
        .context("Failed to connect to CDP WebSocket")?;
    let (mut write, mut read) = ws_stream.split();

    let request = serde_json::json!({
        "id": 1,
        "method": "Page.bringToFront",
        "params": {}
    });

    write
        .send(Message::Text(request.to_string().into()))
        .await
        .context("Failed to send CDP Page.bringToFront request")?;

    tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                        if json.get("id") == Some(&serde_json::json!(1)) {
                            if let Some(error) = json.get("error") {
                                let code = error
                                    .get("code")
                                    .and_then(|value| value.as_i64())
                                    .unwrap_or(0);
                                let message = error
                                    .get("message")
                                    .and_then(|value| value.as_str())
                                    .unwrap_or("Unknown CDP error");
                                return Err(anyhow::anyhow!(
                                    "CDP error (code {}): {}",
                                    code,
                                    message
                                ));
                            }

                            return Ok(());
                        }
                    }
                }
                Ok(_) => continue,
                Err(e) => return Err(anyhow::anyhow!("WebSocket error: {}", e)),
            }
        }

        Err(anyhow::anyhow!(
            "WebSocket closed before Page.bringToFront acknowledgement"
        ))
    })
    .await
    .context(format!(
        "CDP Page.bringToFront timed out ({}s)",
        timeout_secs
    ))??;

    let _ = write.close().await;

    Ok(())
}

#[cfg(test)]
pub(crate) fn read_fixture_http_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    use std::io::Read;
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.ends_with(b"\r\n\r\n") {
        let count = stream.read(&mut buffer).unwrap();
        assert!(count > 0 && request.len() + count <= 8192);
        request.extend_from_slice(&buffer[..count]);
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unreachable_cleanup_endpoint_requires_evidence_the_original_process_exited() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut session = QuestCleanupSession {
            port,
            endpoint: AutomationEndpointIdentity {
                browser_socket: "fixture".into(),
                user_agent: "fixture".into(),
            },
            owners: Vec::new(),
        };
        let pending = std::sync::Mutex::new(vec![session.clone()]);
        assert!(crate::verify_pending_update_cdp_cleanup(&pending)
            .await
            .is_err());
        assert_eq!(pending.lock().unwrap().len(), 1);

        session.owners.push((i32::MAX as u32, 1));
        pending.lock().unwrap().push(session);
        assert!(crate::verify_pending_update_cdp_cleanup(&pending)
            .await
            .is_err());
        let pending = pending.lock().unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].owners.is_empty());
    }

    #[tokio::test]
    async fn automation_preflight_identifies_wrappers_without_renderer_injection() {
        use discord_cdp_launch_core::CdpPortOwner;
        use std::io::Write;
        // Recognized port arguments must not bypass metadata from an Equibop
        // endpoint; an explicitly ambiguous owner must remain unsupported.
        for owner in [
            CdpPortOwner::None,
            CdpPortOwner::Official,
            CdpPortOwner::Vesktop,
            CdpPortOwner::Other,
        ] {
            for (agent, expected_error) in [
                (
                    "Mozilla/5.0 equibop/3.3.2 Chrome/150 Electron/44",
                    Some("Equibop is not currently supported"),
                ),
                (
                    "Mozilla/5.0 Chrome/150 Electron/44",
                    Some("Unsupported CDP client"),
                ),
                ("Mozilla/5.0 Vesktop/1.6.0 Chrome/150", None),
                ("Mozilla/5.0 discord/0.0.100 Chrome/150", None),
            ] {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
                let port = listener.local_addr().unwrap().port();
                let (finished, client_done) = std::sync::mpsc::channel();
                let server = std::thread::spawn(move || {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let request = read_fixture_http_request(&mut stream);
                    assert!(
                        String::from_utf8_lossy(&request).starts_with("GET /json/version HTTP/1.1")
                    );
                    let body = serde_json::json!({"User-Agent": agent,
                        "webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/browser/fixture")}).to_string();
                    stream.write_all(format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
                    ).as_bytes())
                    .unwrap();
                    let _ = client_done.recv_timeout(Duration::from_secs(3));
                });
                let result = ensure_supported_automation_endpoint(port, owner).await;
                let _ = finished.send(());
                server.join().unwrap();
                let expected_error = expected_error
                    .or((owner == CdpPortOwner::Other).then_some("Unsupported CDP client"));
                match expected_error {
                    Some(message) => assert!(result.unwrap_err().contains(message)),
                    None => {
                        result.unwrap();
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn evaluation_disconnects_produce_reconnect_guidance() {
        for graceful in [false, true] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                let request: serde_json::Value =
                    serde_json::from_str(&socket.read().unwrap().into_text().unwrap()).unwrap();
                assert_eq!(request["method"], "Runtime.evaluate");
                if graceful {
                    socket.close(None).unwrap();
                }
                // Also simulate a renderer dying without a WebSocket Close frame.
                drop(socket);
            });
            let error = execute_js_via_ws(&format!("ws://127.0.0.1:{port}"), "1", false, 3)
                .await
                .unwrap_err();
            server.join().unwrap();
            assert!(error_is_target_invalidated(&error));
            let payload = crate::cdp_quest::quest_error_payload(
                &error.context("game evaluation failed"),
                "CDP quest failed",
            );
            assert!(payload
                .as_str()
                .unwrap()
                .contains("reconnect before retrying"));
        }
    }

    #[tokio::test]
    async fn interrupted_handshake_produces_reconnect_guidance() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            read_fixture_http_request(&mut stream);
            // Target disappears before the peer can finish the WS upgrade.
        });
        let error = execute_js_via_ws(&format!("ws://127.0.0.1:{port}"), "1", false, 3)
            .await
            .unwrap_err();
        server.join().unwrap();
        assert!(error_is_target_invalidated(&error));
        assert!(
            crate::cdp_quest::quest_error_payload(&error, "CDP quest failed")
                .as_str()
                .unwrap()
                .contains("reconnect before retrying")
        );
    }

    #[tokio::test]
    async fn oversized_browser_metadata_is_rejected_with_and_without_content_length() {
        use std::io::Write;
        for chunked in [false, true] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (finished, client_done) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                read_fixture_http_request(&mut stream);
                if chunked {
                    let size = CDP_METADATA_MAX_BYTES + 1;
                    let mut response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{size:x}\r\n").into_bytes();
                    response.resize(response.len() + size, b' ');
                    response.extend_from_slice(b"\r\n0\r\n\r\n");
                    let _ = stream.write_all(&response);
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        CDP_METADATA_MAX_BYTES + 1
                    )
                    .unwrap();
                }
                let _ = client_done.recv_timeout(Duration::from_secs(3));
            });
            let error = read_browser_metadata(port).await.unwrap_err();
            let _ = finished.send(());
            server.join().unwrap();
            assert!(error.contains("exceeds"), "{error}");
        }
    }

    #[test]
    fn unrelated_websocket_protocol_errors_keep_their_diagnostics() {
        use tokio_tungstenite::tungstenite::{error::ProtocolError, Error};
        let error = cdp_evaluation_socket_error(Error::Protocol(ProtocolError::InvalidOpcode(15)));
        assert!(!error_is_target_invalidated(&error));
        let payload = crate::cdp_quest::quest_error_payload(&error, "CDP quest failed");
        assert!(payload.as_str().unwrap().contains("invalid opcode"));
    }

    fn mk_target(target_type: &str, title: &str, url: &str) -> CdpTarget {
        mk_target_opt_ws(target_type, title, url, Some("ws://example".to_string()))
    }

    fn mk_target_opt_ws(
        target_type: &str,
        title: &str,
        url: &str,
        ws: Option<String>,
    ) -> CdpTarget {
        CdpTarget {
            id: format!("{}-{}", target_type, title),
            target_type: target_type.to_string(),
            title: title.to_string(),
            url: url.to_string(),
            web_socket_debugger_url: ws,
        }
    }

    #[test]
    fn running_games_js_uses_webpack_push_return_value_and_array_store() {
        assert!(
            JS_READ_RUNNING_GAMES.contains("{}, r => r]"),
            "must capture webpack require from push() return value, not the runtime callback argument"
        );
        assert!(JS_READ_RUNNING_GAMES.contains("Array.isArray(games)"));
        assert!(JS_READ_RUNNING_GAMES.contains("store_views_diff"));
        assert!(JS_READ_RUNNING_GAMES.contains("getCurrentGameForAnalytics"));
        assert!(JS_READ_RUNNING_GAMES.contains("getDebugRunningGame"));
        assert!(!JS_READ_RUNNING_GAMES
            .contains("runtimeRequire => { webpackRequire = runtimeRequire; }"));
        assert!(!JS_READ_RUNNING_GAMES
            .contains("if (typeof value.getRunningGames === \"function\") return { value, path }"));
    }

    #[test]
    fn test_is_discord_target_domain_and_updater_filter() {
        let discord_app = mk_target("page", "Some Title", "https://discordapp.com/channels/@me");
        let discord_updater = mk_target("page", "Discord Updater", "about:blank");
        let worker = mk_target("worker", "Discord", "https://discord.com/app");

        assert!(is_discord_target(&discord_app));
        assert!(!is_discord_target(&discord_updater));
        assert!(!is_discord_target(&worker));
    }

    #[test]
    fn test_select_discord_targets_filters_without_unrelated_fallbacks() {
        let targets = vec![
            mk_target("page", "Discord Updater", "about:blank"),
            mk_target("page", "Discord", "https://discord.com/app"),
            mk_target("page", "Other", "https://discordapp.com/channels/@me"),
            mk_target("page", "Other Site", "https://example.com"),
        ];

        let selected = select_discord_targets(&targets);
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|t| t.url.contains("discord.com")));
        assert!(selected.iter().any(|t| t.url.contains("discordapp.com")));

        let no_match_targets = vec![
            mk_target("page", "Page A", "https://example.com/a"),
            mk_target("page", "Page B", "https://example.com/b"),
        ];
        let fallback = select_discord_targets(&no_match_targets);
        assert!(fallback.is_empty());

        let with_missing_ws = vec![
            mk_target_opt_ws("page", "Discord Main", "https://discord.com/app", None),
            mk_target(
                "page",
                "Discord Secondary",
                "https://discordapp.com/channels/@me",
            ),
        ];
        let filtered = select_discord_targets(&with_missing_ws);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "Discord Secondary");

        let fallback_missing_ws = vec![
            mk_target_opt_ws("page", "Page A", "https://example.com/a", None),
            mk_target_opt_ws("page", "Page B", "https://example.com/b", None),
        ];
        let fallback_none = select_discord_targets(&fallback_missing_ws);
        assert_eq!(fallback_none.len(), 0);
    }

    #[test]
    fn test_select_discord_targets_keeps_overlay_for_cleanup() {
        let targets = vec![
            mk_target("page", "Discord Overlay", "https://discord.com/popout"),
            mk_target("page", "Friends", "https://discord.com/channels/@me"),
        ];
        let selected = select_discord_targets(&targets);
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|t| t.title == "Discord Overlay"));
        assert!(selected.iter().any(|t| t.title == "Friends"));
    }

    fn request_will_be_sent(request_id: &str, url: &str, authorization: Option<&str>) -> String {
        let headers = match authorization {
            Some(value) => serde_json::json!({ "authorization": value }),
            None => serde_json::json!({ "accept": "*/*" }),
        };
        serde_json::json!({
            "method": "Network.requestWillBeSent",
            "params": { "requestId": request_id, "request": { "url": url, "headers": headers } }
        })
        .to_string()
    }

    fn extra_info(request_id: &str, authorization: &str) -> String {
        serde_json::json!({
            "method": "Network.requestWillBeSentExtraInfo",
            "params": {
                "requestId": request_id,
                "headers": {
                    "authorization": authorization,
                    "x-super-properties": "eyJvcyI6ICJXaW5kb3dzIn0="
                }
            }
        })
        .to_string()
    }

    #[test]
    fn test_is_discord_api_url_rejects_cdn_and_webhooks() {
        assert!(is_discord_api_url("https://discord.com/api/v9/users/@me"));
        assert!(is_discord_api_url(
            "https://canary.discord.com/api/v9/users/@me"
        ));
        assert!(!is_discord_api_url("https://cdn.discordapp.com/api/v9/x"));
        assert!(!is_discord_api_url(
            "https://discord.com/api/webhooks/1/abc"
        ));
        assert!(!is_discord_api_url("http://discord.com/api/v9/users/@me"));
        assert!(!is_discord_api_url(
            "https://evil.example.com/api/v9/users/@me"
        ));
    }

    #[test]
    fn test_extract_auth_matches_extra_info_after_request() {
        let mut state = CdpAuthCorrelator::default();
        let api = request_will_be_sent("req-1", "https://discord.com/api/v9/users/@me", None);
        assert_eq!(extract_auth_from_cdp_event(&api, &mut state), None);

        let found = extract_auth_from_cdp_event(&extra_info("req-1", "token-a"), &mut state);
        assert_eq!(
            found.as_ref().map(|(auth, _)| auth.as_str()),
            Some("token-a")
        );
        assert!(found.unwrap().1.is_some());
    }

    #[test]
    fn test_extract_auth_buffers_extra_info_arriving_first() {
        let mut state = CdpAuthCorrelator::default();
        // CDP gives no ordering guarantee between the two events.
        assert_eq!(
            extract_auth_from_cdp_event(&extra_info("req-2", "token-b"), &mut state),
            None
        );

        let api = request_will_be_sent("req-2", "https://discord.com/api/v9/users/@me", None);
        let found = extract_auth_from_cdp_event(&api, &mut state);
        assert_eq!(
            found.as_ref().map(|(auth, _)| auth.as_str()),
            Some("token-b")
        );
        assert!(found.unwrap().1.is_some());
    }

    #[test]
    fn test_extract_auth_ignores_extra_info_for_non_api_requests() {
        let mut state = CdpAuthCorrelator::default();

        // ExtraInfo first, then a non-Discord-API URL: nothing must be emitted.
        assert_eq!(
            extract_auth_from_cdp_event(&extra_info("req-3", "not-a-session"), &mut state),
            None
        );
        let cdn = request_will_be_sent("req-3", "https://cdn.discordapp.com/avatars/1/a.png", None);
        assert_eq!(extract_auth_from_cdp_event(&cdn, &mut state), None);

        // The buffer must also be dropped, not replayed by a later ExtraInfo.
        assert_eq!(
            extract_auth_from_cdp_event(&extra_info("req-3", "not-a-session"), &mut state),
            None
        );
    }

    #[test]
    fn test_extract_auth_prefers_request_headers_when_present() {
        let mut state = CdpAuthCorrelator::default();
        let api = request_will_be_sent(
            "req-4",
            "https://discord.com/api/v9/users/@me",
            Some("token-inline"),
        );
        let found = extract_auth_from_cdp_event(&api, &mut state);
        assert_eq!(
            found.as_ref().map(|(auth, _)| auth.as_str()),
            Some("token-inline")
        );
    }

    #[test]
    fn test_extract_auth_from_runtime_response_accepts_only_our_evaluation() {
        let response = serde_json::json!({
            "id": AUTH_TOKEN_EVALUATION_ID,
            "result": { "result": { "type": "string", "value": "a-valid-looking-session-token" } }
        })
        .to_string();
        let token = extract_auth_from_runtime_response(&response).unwrap();
        assert_eq!(token.as_str(), "a-valid-looking-session-token");

        let unrelated = serde_json::json!({
            "id": 99,
            "result": { "result": { "type": "string", "value": "must-not-be-read" } }
        })
        .to_string();
        assert!(extract_auth_from_runtime_response(&unrelated).is_none());
    }

    #[test]
    fn test_extract_auth_from_runtime_response_rejects_empty_or_short_values() {
        for value in ["", "undefined", "too-short"] {
            let response = serde_json::json!({
                "id": AUTH_TOKEN_EVALUATION_ID,
                "result": { "result": { "type": "string", "value": value } }
            })
            .to_string();
            assert!(extract_auth_from_runtime_response(&response).is_none());
        }
    }

    #[tokio::test]
    #[ignore = "requires a live Discord or Vesktop CDP session on the default debugging port"]
    async fn live_cdp_session_validates_without_leaking_token() {
        let session = capture_discord_auth_via_cdp(DEFAULT_CDP_PORT, Duration::from_secs(20))
            .await
            .expect("CDP session should be capturable");
        assert!(
            session.authorization.len() > 20,
            "captured authorization should look like a session token"
        );

        let debug = format!("{session:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains(session.authorization.as_str()));

        let client = crate::discord_api::DiscordApiClient::new(session.authorization.to_string())
            .expect("API client should accept the captured authorization");
        let user = client
            .get_current_user()
            .await
            .expect("captured session should validate against /users/@me");
        println!(
            "live cdp login ok usernameLen={} idLen={}",
            user.username.len(),
            user.id.len()
        );
    }

    #[tokio::test]
    #[ignore = "hits Discord API with a synthetic invalid token"]
    async fn live_invalid_token_is_rejected_by_discord_api() {
        let client = crate::discord_api::DiscordApiClient::new(
            "invalid-vesktop-e2e-token-not-a-real-session".to_string(),
        )
        .expect("client construction does not validate the token");
        let error = client
            .get_current_user()
            .await
            .expect_err("Discord must reject an invalid token");
        let message = error.to_string();
        assert!(
            !message.contains("invalid-vesktop-e2e-token-not-a-real-session"),
            "API errors must not echo the supplied token"
        );
        println!("invalid token rejected without leaking the secret");
    }

    #[test]
    fn windows_cdp_resets_are_retryable_parse_and_4xx_are_not() {
        let reset = CdpListError::ConnectionFailed {
            port: 9223,
            source: std::io::Error::from_raw_os_error(10054),
        };
        let refused = CdpListError::ConnectionFailed {
            port: 9223,
            source: std::io::Error::from_raw_os_error(10061),
        };
        let http_400 = CdpListError::HttpStatus {
            port: 9223,
            status: 400,
        };
        let invalid = CdpListError::InvalidResponse {
            port: 9223,
            details: "not json".to_string(),
        };

        assert!(is_transient_cdp_endpoint_error(&reset));
        assert!(is_transient_cdp_endpoint_error(&refused));
        assert!(!is_transient_cdp_endpoint_error(&http_400));
        assert!(!is_transient_cdp_endpoint_error(&invalid));

        let wrapped = anyhow::Error::new(reset).context("CDP endpoint reset / unreachable");
        assert!(error_is_cdp_endpoint_failure(&wrapped));
        assert!(!error_is_cdp_endpoint_failure(&anyhow::anyhow!(
            "CDP module initialization failed: webpack missing"
        )));
    }

    #[test]
    fn cdp_target_list_retry_delay_stays_within_100_to_400ms() {
        assert_eq!(cdp_target_list_retry_delay_ms(0), 100);
        assert_eq!(cdp_target_list_retry_delay_ms(1), 200);
        assert_eq!(cdp_target_list_retry_delay_ms(2), 400);
        assert_eq!(cdp_target_list_retry_delay_ms(3), 400);
    }

    #[tokio::test]
    async fn initial_target_binding_retries_loading_and_stops_after_three_attempts() {
        use std::io::Write;
        for stays_loading in [false, true] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let attempts = if stays_loading { 3 } else { 2 };
                for attempt in 0..attempts {
                    let (mut http, _) = listener.accept().unwrap();
                    http.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let request = read_fixture_http_request(&mut http);
                    assert!(String::from_utf8_lossy(&request).starts_with("GET /json"));
                    let body = serde_json::json!([{"id":"initial", "type":"page", "title":"Discord",
                        "url":"https://discord.com/channels/@me",
                        "webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/page/initial")}]).to_string();
                    http.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            body
                        )
                        .as_bytes(),
                    )
                    .unwrap();
                    // Windows may reset a just-written fixture connection before
                    // the peer receives the body. Retain it without delaying WS accept.
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        drop(http);
                    });
                    let (stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                    let _ = socket.read().unwrap();
                    let loading = stays_loading || attempt == 0;
                    socket
                        .send(Message::Text(
                            serde_json::json!({"id":1,"result":{"result":{"value":{
                        "appRootPresent":true,"moduleLoaderPresent":!loading,"loading":loading,
                        "nativeBridgePresent":false,"focused":false,"documentGeneration":"100"}}}})
                            .to_string()
                            .into(),
                        ))
                        .unwrap();
                    let _ = socket.read();
                }
            });
            TASK_TARGET
                .scope(std::cell::RefCell::new(None), async {
                    let result = pin_discord_target(port).await;
                    if stays_loading {
                        assert!(result
                            .unwrap_err()
                            .to_string()
                            .contains("cdp_runtime_unavailable"));
                        assert!(TASK_TARGET.with(|slot| slot.borrow().is_none()));
                    } else {
                        result.unwrap();
                        assert_eq!(
                            TASK_TARGET.with(|slot| slot
                                .borrow()
                                .as_ref()
                                .unwrap()
                                .target
                                .id
                                .clone()),
                            "initial"
                        );
                        // Once bound, a second pin never discovers a replacement.
                        pin_discord_target(port).await.unwrap();
                    }
                })
                .await;
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn pinned_target_reload_is_terminal_without_rediscovery() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            read_fixture_http_request(&mut stream);
            let body = serde_json::json!([{"id":"pinned", "type":"page", "title":"Discord", "url":"https://discord.com/unknown-route",
                "webSocketDebuggerUrl":format!("ws://127.0.0.1:{port}/devtools/page/pinned")}]).to_string();
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                drop(stream);
            });
            for generation in ["100", "100", "200"] {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut socket = tokio_tungstenite::tungstenite::accept(stream).unwrap();
                let request: serde_json::Value =
                    serde_json::from_str(&socket.read().unwrap().into_text().unwrap()).unwrap();
                assert_eq!(request["method"], "Runtime.evaluate");
                socket.send(Message::Text(serde_json::json!({"id":1,"result":{"result":{"value":{
                    "appRootPresent":true,"moduleLoaderPresent":true,"nativeBridgePresent":false,"focused":false,
                    "loading":false,"documentGeneration":generation}}}}).to_string().into())).unwrap();
                let _ = socket.read();
            }
        });
        // This fixture counts foreground probes; keep the independent periodic
        // monitor out of that sequence (it has its own closure test below).
        TASK_TARGET
            .scope(std::cell::RefCell::new(None), async {
                pin_discord_target(port).await.unwrap();
                assert_eq!(get_primary_discord_target(port).await.unwrap().id, "pinned");
                let error = get_primary_discord_target(port).await.unwrap_err();
                assert!(error_is_target_invalidated(&error));
            })
            .await;
        server.join().unwrap();
    }

    #[tokio::test]
    // tungstenite's handshake callback requires an unboxed HTTP ErrorResponse.
    #[allow(clippy::result_large_err)]
    async fn pinned_target_retries_transient_failure_and_loading_without_rediscovery() {
        for loading in [false, true] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                for attempt in 0..2 {
                    let (stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut socket = tokio_tungstenite::tungstenite::accept_hdr(
                        stream,
                        |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                         response| {
                            assert_eq!(request.uri().path(), "/devtools/page/pinned");
                            Ok(response)
                        },
                    )
                    .unwrap();
                    let request: serde_json::Value =
                        serde_json::from_str(&socket.read().unwrap().into_text().unwrap()).unwrap();
                    assert_eq!(request["method"], "Runtime.evaluate");
                    let reply = if attempt == 0 && !loading {
                        serde_json::json!({"id":1,"error":{"code":-32000,"message":"temporary failure"}})
                    } else {
                        serde_json::json!({"id":1,"result":{"result":{"value":{
                            "appRootPresent":true,"moduleLoaderPresent":attempt > 0,
                            "nativeBridgePresent":false,"focused":false,"loading":attempt == 0,
                            "documentGeneration":"100"}}}})
                    };
                    socket
                        .send(Message::Text(reply.to_string().into()))
                        .unwrap();
                    let _ = socket.read();
                }
            });
            let bound = BoundDiscordTarget {
                port,
                generation: "100".into(),
                target: CdpTarget {
                    id: "pinned".into(),
                    target_type: "page".into(),
                    title: "Discord".into(),
                    url: "https://discord.com/unknown-route".into(),
                    web_socket_debugger_url: Some(format!(
                        "ws://127.0.0.1:{port}/devtools/page/pinned"
                    )),
                },
            };
            TASK_TARGET
                .scope(std::cell::RefCell::new(Some(bound)), async {
                    assert_eq!(get_primary_discord_target(port).await.unwrap().id, "pinned");
                })
                .await;
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn monitor_stops_an_idle_task_when_its_target_closes() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let result = with_pinned_discord_session(async {
            TASK_TARGET.with(|slot| {
                *slot.borrow_mut() = Some(BoundDiscordTarget {
                    port,
                    generation: "100".into(),
                    target: CdpTarget {
                        id: "closed".into(),
                        target_type: "page".into(),
                        title: "Discord".into(),
                        url: "https://discord.com/unknown".into(),
                        web_socket_debugger_url: Some(format!(
                            "ws://127.0.0.1:{port}/devtools/page/closed"
                        )),
                    },
                })
            });
            std::future::pending::<Result<()>>().await
        })
        .await;
        assert!(error_is_target_invalidated(&result.unwrap_err()));
    }
}
