// X-Super-Properties Management Module
// Implements hybrid strategy: prioritizes extraction from local Discord client, falls back to dynamic generation

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

mod environment;

pub fn host_architecture() -> String {
    environment::os_arch()
}
pub mod cdp;
mod heartbeat;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Discord client mod detection bits (128-bit mask)
/// Environment detection flags embedded in launch signatures.
pub(crate) const CLIENT_MOD_DETECTION_BITS: u128 = 0b00000000100000000001000000010000000010000001000000001000000000000010000010000001000000000100000000000001000000000000100000000000;

const PHOENIX_LAUNCH_SIGNATURE_CLEAR_BITS: [u8; 12] =
    [8, 19, 27, 36, 43, 52, 66, 72, 79, 89, 103, 116];

/// Ordered fields observed in the local Windows desktop payload. The
/// heartbeat field is inserted only after an authenticated focused session
/// has created one, while the other fields are present at profile selection.
const PHOENIX_WINDOWS_FIELD_ORDER: [&str; 21] = [
    "os",
    "browser",
    "release_channel",
    "client_version",
    "os_version",
    "os_version_is_release",
    "os_arch",
    "app_arch",
    "system_locale",
    "has_client_mods",
    "client_launch_id",
    "browser_user_agent",
    "browser_version",
    "os_sdk_version",
    "client_build_number",
    "native_build_number",
    "os_build_revision",
    "client_event_source",
    "launch_signature",
    "client_heartbeat_session_id",
    "client_app_state",
];

// ─────────────────────────────────────────────────────────────────────────────
// Discord client version constants — update these together when Discord ships
// a new client release.  Every other module references these instead of
// hardcoding their own values.
// ─────────────────────────────────────────────────────────────────────────────
// Fallback versions verified against Discord Stable for Windows x64 on 2026-12-18.
pub(crate) const DEFAULT_CLIENT_VERSION: &str = "1.0.9274";
pub(crate) const DEFAULT_CHROME_VERSION: &str = "152.0.7977.169";
pub(crate) const DEFAULT_ELECTRON_VERSION: &str = "44.12.1";
pub(crate) const DEFAULT_OS_VERSION: &str = "10.0.19045";
pub(crate) const DEFAULT_OS_SDK_VERSION: &str = "19045";
pub(crate) const DEFAULT_CLIENT_BUILD_NUMBER: u64 = 696846;
pub(crate) const DEFAULT_NATIVE_BUILD_NUMBER: u64 = 101645;
/// Phoenix 2.0.102170 reports the embedded Chromium/Electron version as its
/// browser version in the native request capture.
pub(crate) const PHOENIX_2_0_102170_BROWSER_VERSION: &str = "44.12.1";

pub(crate) fn discord_user_agent(client_version: &str) -> String {
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) discord/{} Chrome/{} Electron/{} Safari/537.36",
        client_version, DEFAULT_CHROME_VERSION, DEFAULT_ELECTRON_VERSION
    )
}

/// SuperProperties Source Mode
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceMode {
    /// Obtained via CDP from Discord client (most accurate)
    Cdp,
    /// Parsed from Discord website JavaScript
    RemoteJs,
    /// Use built-in default values (fallback)
    Default,
    /// Use a version from the local simulation catalog. Phoenix uses this
    /// mode so request preparation never needs to read a real Discord client.
    Simulation,
}

impl SourceMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceMode::Cdp => "cdp",
            SourceMode::RemoteJs => "remote_js",
            SourceMode::Default => "default",
            SourceMode::Simulation => "simulation",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            SourceMode::Cdp => "CDP (Discord Client)",
            SourceMode::RemoteJs => "Remote JS",
            SourceMode::Default => "Default",
            SourceMode::Simulation => "Simulation",
        }
    }
}

/// Metadata for one client profile used by the local simulation runtime.
/// Keeping this shape independent from the request manager lets the catalog
/// be shared by the Rust command and the frontend without touching Discord's
/// installed files or renderer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SimulationClientMetadata {
    pub id: String,
    pub family: String,
    pub label: String,
    pub client_version: String,
    pub client_build_number: u64,
    pub native_build_number: u64,
    #[serde(default)]
    pub chrome_version: Option<String>,
    #[serde(default)]
    pub electron_version: Option<String>,
    pub browser_version: String,
}

/// X-Super-Properties struct
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuperProperties {
    pub os: String,
    pub browser: String,
    pub release_channel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    pub os_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_arch: Option<String>,
    pub system_locale: String,
    pub has_client_mods: bool,
    pub browser_user_agent: String,
    pub browser_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_sdk_version: Option<String>,
    pub client_build_number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_build_number: Option<u64>,
    pub client_event_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_launch_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_heartbeat_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_app_state: Option<String>,
}

/// Request identity snapshot shared by User-Agent and X-Super-Properties.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientIdentity {
    pub user_agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    pub browser_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_build_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_build_number: Option<u64>,
    pub source: String,
}

/// Runtime request header profile. Sensitive values should stay in memory.
#[derive(Debug, Clone)]
pub struct HeaderProfile {
    pub timezone: String,
    pub timezone_source: String,
    pub locale: String,
    pub locale_source: String,
    pub accept_language: String,
    pub accept_language_source: String,
    pub installation_id: Option<String>,
    pub installation_id_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeaderProfilePreview {
    pub timezone: String,
    pub timezone_source: String,
    pub locale: String,
    pub locale_source: String,
    pub accept_language: String,
    pub accept_language_source: String,
    pub installation_id_present: bool,
    pub installation_id_source: String,
}

impl HeaderProfile {
    fn default_locale() -> (String, String) {
        let from_env = std::env::var("LANG")
            .ok()
            .and_then(|raw| raw.split('.').next().map(str::to_string))
            .map(|locale| locale.replace('_', "-"))
            .filter(|locale| {
                !locale.trim().is_empty()
                    && locale != "C"
                    && locale != "POSIX"
                    && !locale.starts_with("C-")
            });

        match from_env {
            Some(locale) => (locale, "system".to_string()),
            None => ("en-US".to_string(), "default".to_string()),
        }
    }

    fn default_timezone() -> (String, String) {
        match std::env::var("TZ") {
            Ok(timezone) if !timezone.trim().is_empty() => (timezone, "system".to_string()),
            _ => ("UTC".to_string(), "default".to_string()),
        }
    }

    fn accept_language_for_locale(locale: &str) -> String {
        if locale.eq_ignore_ascii_case("en-US") {
            "en-US,en;q=0.9".to_string()
        } else {
            format!("{},en-US;q=0.9,en;q=0.8", locale)
        }
    }

    pub fn new() -> Self {
        let (locale, locale_source) = Self::default_locale();
        let (timezone, timezone_source) = Self::default_timezone();

        Self {
            timezone,
            timezone_source,
            accept_language: Self::accept_language_for_locale(&locale),
            accept_language_source: locale_source.clone(),
            locale,
            locale_source,
            installation_id: None,
            installation_id_source: "absent".to_string(),
        }
    }

    pub fn preview(&self) -> HeaderProfilePreview {
        HeaderProfilePreview {
            timezone: self.timezone.clone(),
            timezone_source: self.timezone_source.clone(),
            locale: self.locale.clone(),
            locale_source: self.locale_source.clone(),
            accept_language: self.accept_language.clone(),
            accept_language_source: self.accept_language_source.clone(),
            installation_id_present: self.installation_id.is_some(),
            installation_id_source: self.installation_id_source.clone(),
        }
    }

    fn apply_headers(&mut self, headers: &HashMap<String, String>) {
        for (key, value) in headers {
            let key = key.to_ascii_lowercase();
            let value = value.trim();
            if value.is_empty() || value == "[redacted]" {
                continue;
            }

            match key.as_str() {
                "x-discord-timezone" => {
                    self.timezone = value.to_string();
                    self.timezone_source = "cdp".to_string();
                }
                "x-discord-locale" => {
                    self.locale = value.to_string();
                    self.locale_source = "cdp".to_string();
                }
                "accept-language" => {
                    self.accept_language = value.to_string();
                    self.accept_language_source = "cdp".to_string();
                }
                "x-installation-id" => {
                    self.installation_id = Some(value.to_string());
                    self.installation_id_source = "cdp".to_string();
                }
                _ => {}
            }
        }
    }
}

impl Default for HeaderProfile {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for SuperProperties {
    fn default() -> Self {
        Self {
            os: "Windows".to_string(),
            browser: "Discord Client".to_string(),
            release_channel: "stable".to_string(),
            client_version: Some(DEFAULT_CLIENT_VERSION.to_string()),
            os_version: DEFAULT_OS_VERSION.to_string(),
            os_arch: Some("x64".to_string()),
            app_arch: Some("x64".to_string()),
            system_locale: "en-US".to_string(),
            has_client_mods: false, // Must be false
            browser_user_agent: discord_user_agent(DEFAULT_CLIENT_VERSION),
            browser_version: DEFAULT_ELECTRON_VERSION.to_string(),
            os_sdk_version: Some(DEFAULT_OS_SDK_VERSION.to_string()),
            client_build_number: DEFAULT_CLIENT_BUILD_NUMBER,
            native_build_number: Some(DEFAULT_NATIVE_BUILD_NUMBER),
            client_event_source: None,
            launch_signature: None,
            client_launch_id: None,
            client_heartbeat_session_id: None,
            client_app_state: Some("focused".to_string()),
        }
    }
}

impl SuperProperties {
    /// Builds a Gateway Identify payload (op 2) from the current properties.
    /// The `token` parameter is the user's authentication token.
    pub fn to_gateway_identify_payload(&self, token: &str) -> serde_json::Value {
        serde_json::json!({
            "op": 2,
            "d": {
                "token": token,
                "capabilities": 30717,
                "properties": {
                    "os": &self.os,
                    "browser": &self.browser,
                    "device": "",
                    "system_locale": &self.system_locale,
                    "browser_user_agent": &self.browser_user_agent,
                    "browser_version": &self.browser_version,
                    "os_version": &self.os_version,
                    "referrer": "",
                    "referring_domain": "",
                    "referrer_current": "",
                    "referring_domain_current": "",
                    "release_channel": &self.release_channel,
                    "client_build_number": self.client_build_number,
                    "client_event_source": &self.client_event_source
                },
                "presence": {
                    "status": "online",
                    "since": 0,
                    "activities": [],
                    "afk": false
                },
                "compress": false,
                "client_state": {
                    "guild_versions": {},
                    "highest_last_message_id": "0",
                    "read_state_version": 0,
                    "user_guild_settings_version": -1,
                    "user_settings_version": -1,
                    "private_channels_version": "0",
                    "api_code_version": 0
                }
            }
        })
    }
}

/// Generates a clean launch_signature (clears detection bits)
pub fn generate_clean_launch_signature() -> String {
    signature_from_bytes(*Uuid::new_v4().as_bytes(), 0)
}

/// Generate the launch signature used by the Phoenix native client.
///
/// Phoenix consumes a random little-endian `u128`, renders that value in UUID
/// display byte order, stamps the UUID version and variant, and clears the
/// client-environment detection bits at fixed bit positions.
pub fn generate_phoenix_launch_signature() -> String {
    phoenix_signature_from_bytes(rand::rng().random())
}

/// Format one CSPRNG-generated little-endian `u128` as a UUID v4.
///
/// The native Rust client obtains 16 random bytes, interprets them as a
/// little-endian integer, and then emits the integer in UUID display byte
/// order. Keeping this conversion in one helper is important because applying
/// the launch-signature mask to `client_launch_id` would produce a different
/// identity from Phoenix.
fn uuid_v4_from_little_endian_bytes(raw: [u8; 16]) -> String {
    let mut display = u128::from_le_bytes(raw).to_be_bytes();
    display[6] = (display[6] & 0x0f) | 0x40;
    display[8] = (display[8] & 0x3f) | 0x80;
    Uuid::from_bytes(display).to_string()
}

fn phoenix_signature_from_bytes(raw: [u8; 16]) -> String {
    let mut display = u128::from_le_bytes(raw).to_be_bytes();
    display[6] = (display[6] & 0x0f) | 0x40;
    display[8] = (display[8] & 0x3f) | 0x80;
    for bit in PHOENIX_LAUNCH_SIGNATURE_CLEAR_BITS {
        display[(bit >> 3) as usize] &= !(0x80 >> (bit & 7));
    }
    Uuid::from_bytes(display).to_string()
}

/// Stamp UUID version/variant bits and overwrite the environment flags.
pub fn signature_from_bytes(mut bytes: [u8; 16], detected: u128) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let value = (u128::from_be_bytes(bytes) & !CLIENT_MOD_DETECTION_BITS)
        | (detected & CLIENT_MOD_DETECTION_BITS);
    Uuid::from_u128(value).to_string()
}

/// Generates client_launch_id (called once per application launch)
pub fn generate_client_launch_id() -> String {
    uuid_v4_from_little_endian_bytes(rand::rng().random())
}

/// One immutable identity is used for all headers and decision query parameters.
#[derive(Clone)]
pub struct RequestIdentity {
    pub properties: Value,
    pub base64: String,
    pub user_agent: String,
    pub heartbeat_session_id: Option<String>,
    pub ad_session_id: String,
    pub header_profile: HeaderProfile,
}

/// Local launch identity survives source refreshes; imported identities belong
/// to a verified renderer/account and never overwrite the local fallback.
#[derive(Clone)]
pub struct XSuperPropertiesManager {
    client_ad_session_id: String,
    local_base: Value,
    properties: Value,
    encoded: String,
    pub session_key: String,
    pub account_id: Option<String>,
    pub cdp_port: Option<u16>,
    renderer_key: Option<String>,
    renderer_fallback: Option<Value>,
    source_mode: SourceMode,
    local_mode: SourceMode,
    header_profile: HeaderProfile,
    local_session: heartbeat::Heartbeat,
    focused: bool,
    pub field_sources: Map<String, Value>,
    pub degradation_reason: Option<String>,
    credential: Option<String>,
    metadata_sources: Map<String, Value>,
    simulation_family: Option<String>,
    simulation_client_id: Option<String>,
    simulation_restore: Option<SimulationRestore>,
}

#[derive(Clone)]
struct SimulationRestore {
    local_base: Value,
    properties: Value,
    encoded: String,
    source_mode: SourceMode,
    local_mode: SourceMode,
    field_sources: Map<String, Value>,
    metadata_sources: Map<String, Value>,
}

impl XSuperPropertiesManager {
    pub fn new() -> Self {
        let client_launch_id = generate_client_launch_id();
        let launch_signature = generate_clean_launch_signature();
        let local_base = local_properties(&client_launch_id, &launch_signature);
        let mut manager = Self {
            client_ad_session_id: Uuid::new_v4().to_string(),
            properties: local_base.clone(),
            local_base,
            encoded: String::new(),
            session_key: Uuid::new_v4().to_string(),
            account_id: None,
            credential: None,
            cdp_port: None,
            renderer_key: None,
            renderer_fallback: None,
            source_mode: SourceMode::Default,
            local_mode: SourceMode::Default,
            header_profile: HeaderProfile::new(),
            local_session: Default::default(),
            focused: false,
            field_sources: Map::new(),
            degradation_reason: None,
            metadata_sources: Map::new(),
            simulation_family: None,
            simulation_client_id: None,
            simulation_restore: None,
        };
        manager.use_local(None);
        manager
    }

    pub fn candidate(&self, credential: String) -> Self {
        let mut next = self.clone();
        next.session_key = Uuid::new_v4().to_string();
        if self.credential.as_ref() != Some(&credential) {
            next.client_ad_session_id = Uuid::new_v4().to_string();
        }
        next.account_id = None;
        next.credential = Some(credential);
        next.local_session.session = None;
        next.local_session.credential = None;
        next.local_session.defer_writes = true;
        next.cdp_port = None;
        next.renderer_key = None;
        next.renderer_fallback = None;
        next.header_profile = HeaderProfile::new();
        next.use_local(None);
        next
    }

    pub fn configure_storage(&mut self, path: PathBuf) {
        self.local_session.path = Some(path);
    }

    pub fn commit(&mut self, current: &Self) {
        self.focused = current.focused;
        self.local_session.commit(now_ms());
        self.activity_tick(now_ms());
    }

    pub fn authenticate(&mut self, account: String) {
        self.account_id = Some(account);
        if let Some(credential) = self.credential.clone() {
            self.local_session.bind(credential, now_ms());
        }
        self.activity_tick(now_ms());
    }

    pub fn logout(&mut self) -> std::io::Result<()> {
        self.local_session.clear()?;
        self.account_id = None;
        self.credential = None;
        self.session_key = Uuid::new_v4().to_string();
        self.cdp_port = None;
        self.renderer_key = None;
        self.renderer_fallback = None;
        self.header_profile = HeaderProfile::new();
        self.use_local(None);
        Ok(())
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.activity_tick(now_ms());
    }

    pub fn activity_tick(&mut self, now: u64) {
        self.local_session
            .update(self.account_id.is_some() && self.focused, now);
        if self.source_mode != SourceMode::Cdp {
            self.use_local_at(None, now);
        }
    }

    pub fn set_client_info(&mut self, version: String, native_build: Option<u64>) {
        // A real client refresh exits a previous simulation override. The
        // selected simulation profile is reapplied explicitly when the user
        // starts another Phoenix simulation.
        self.local_mode = SourceMode::Default;
        self.simulation_family = None;
        self.simulation_client_id = None;
        self.simulation_restore = None;
        let launch = self.local_base["client_launch_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let signature = self.local_base["launch_signature"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let defaults = local_properties(&launch, &signature);
        if let Some(fields) = self.local_base.as_object_mut() {
            for key in [
                "client_version",
                "client_build_number",
                "native_build_number",
                "browser_version",
                "browser_user_agent",
                "os_version_is_release",
                "os_build_revision",
            ] {
                if let Some(value) = defaults.get(key) {
                    fields.insert(key.to_string(), value.clone());
                } else {
                    fields.shift_remove(key);
                }
            }
        }
        self.metadata_sources.clear();
        self.local_base["client_version"] = version.clone().into();
        self.local_base["browser_user_agent"] =
            desktop_user_agent(&version, &self.local_base).into();
        self.metadata_sources
            .insert("client_version".into(), "update_manifest".into());
        self.metadata_sources
            .insert("browser_user_agent".into(), "generated".into());
        if let Some(build) = native_build {
            self.local_base["native_build_number"] = build.into();
            self.metadata_sources
                .insert("native_build_number".into(), "update_manifest".into());
        }
        if self.source_mode != SourceMode::Cdp {
            self.use_local(None);
        }
    }

    /// Apply a catalog profile to local request metadata. Profiles selected
    /// from the simulation catalog intentionally use `SourceMode::Simulation`,
    /// which makes request preparation skip CDP and keeps the real Discord
    /// client untouched for both Phoenix and legacy Electron-compatible
    /// profiles.
    pub fn set_simulation_client_info(&mut self, metadata: &SimulationClientMetadata) {
        if self.simulation_family.is_none() {
            self.simulation_restore = Some(SimulationRestore {
                local_base: self.local_base.clone(),
                properties: self.properties.clone(),
                encoded: self.encoded.clone(),
                source_mode: self.source_mode,
                local_mode: self.local_mode,
                field_sources: self.field_sources.clone(),
                metadata_sources: self.metadata_sources.clone(),
            });
        }
        if metadata.family == "phoenix" {
            if self.simulation_family.as_deref() != Some("phoenix") {
                self.local_base["launch_signature"] = generate_phoenix_launch_signature().into();
            }
        } else if self.simulation_family.as_deref() == Some("phoenix") {
            self.local_base["launch_signature"] = generate_clean_launch_signature().into();
        }
        self.simulation_family = Some(metadata.family.clone());
        self.simulation_client_id = Some(metadata.id.clone());
        self.local_base["client_version"] = metadata.client_version.clone().into();
        self.local_base["client_build_number"] = metadata.client_build_number.into();
        self.local_base["native_build_number"] = metadata.native_build_number.into();
        self.local_base["browser_version"] = metadata.browser_version.clone().into();
        self.local_base["browser_user_agent"] =
            simulation_user_agent(metadata, &self.local_base).into();
        if metadata.family == "phoenix" {
            // The Windows Phoenix capture contains these two desktop fields.
            // The revision is explicitly null in the capture, while the
            // release marker is a JSON boolean.
            self.local_base["os_version_is_release"] = true.into();
            self.local_base["os_build_revision"] = Value::Null;
            self.local_base = reorder_properties(&self.local_base, &PHOENIX_WINDOWS_FIELD_ORDER);
        } else if let Some(fields) = self.local_base.as_object_mut() {
            fields.shift_remove("os_version_is_release");
            fields.shift_remove("os_build_revision");
        }
        self.metadata_sources
            .insert("client_version".into(), "simulation_catalog".into());
        self.metadata_sources
            .insert("client_build_number".into(), "simulation_catalog".into());
        self.metadata_sources
            .insert("native_build_number".into(), "simulation_catalog".into());
        self.metadata_sources
            .insert("browser_version".into(), "simulation_catalog".into());
        self.metadata_sources
            .insert("browser_user_agent".into(), "simulation_catalog".into());
        self.local_mode = SourceMode::Simulation;
        self.source_mode = self.local_mode;
        self.use_local(None);
    }

    /// Remove a simulation profile and restore the built-in Electron fallback.
    pub fn clear_simulation_client_info(&mut self) {
        if let Some(restore) = self.simulation_restore.take() {
            self.local_base = restore.local_base;
            self.properties = restore.properties;
            self.encoded = restore.encoded;
            self.source_mode = restore.source_mode;
            self.local_mode = restore.local_mode;
            self.field_sources = restore.field_sources;
            self.metadata_sources = restore.metadata_sources;
            self.simulation_family = None;
            self.simulation_client_id = None;
            return;
        }
        let launch = self.local_base["client_launch_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let signature = if self.simulation_family.as_deref() == Some("phoenix") {
            generate_clean_launch_signature()
        } else {
            self.local_base["launch_signature"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        let defaults = local_properties(&launch, &signature);
        for key in [
            "client_version",
            "client_build_number",
            "native_build_number",
            "browser_version",
            "browser_user_agent",
        ] {
            self.local_base[key] = defaults[key].clone();
        }
        if let Some(fields) = self.local_base.as_object_mut() {
            fields.shift_remove("os_version_is_release");
            fields.shift_remove("os_build_revision");
        }
        self.metadata_sources.clear();
        self.simulation_family = None;
        self.simulation_client_id = None;
        self.local_mode = SourceMode::Default;
        self.source_mode = SourceMode::Default;
        self.use_local(None);
    }

    pub fn clear_simulation_client_info_if(&mut self, expected_client_id: Option<&str>) -> bool {
        if self.source_mode != SourceMode::Simulation {
            return false;
        }
        if expected_client_id.is_some()
            && self.simulation_client_id.as_deref() != expected_client_id
        {
            return false;
        }
        self.clear_simulation_client_info();
        true
    }

    pub fn prepare_cdp_login(&mut self) {
        if self.source_mode == SourceMode::Simulation {
            self.clear_simulation_client_info();
        }
        self.simulation_family = None;
        self.simulation_client_id = None;
        self.simulation_restore = None;
        self.local_mode = SourceMode::Default;
        self.source_mode = SourceMode::Default;
        self.metadata_sources.clear();
        self.use_local(None);
    }

    /// Accept a verified captured header. Encoding is retained if nothing changes.
    pub fn set_from_cdp(&mut self, base64_value: &str, decoded: &Value) {
        self.apply_cdp(
            base64_value,
            decoded,
            &Value::Object(Map::new()),
            None,
            None,
        );
    }

    pub fn apply_cdp(
        &mut self,
        encoded: &str,
        decoded: &Value,
        fallback: &Value,
        heartbeat: Option<Option<String>>,
        focus: Option<bool>,
    ) {
        if !decoded.is_object() {
            self.use_local(Some("invalid_cdp_properties".into()));
            return;
        }
        let mut properties = decoded.clone();
        self.field_sources = properties
            .as_object()
            .unwrap()
            .keys()
            .map(|key| (key.clone(), Value::from("cdp")))
            .collect();
        // Source fallback carries DiscordNative/UA/probe values. Do not replace
        // explicit nulls or supplement native data into a browser-only branch.
        for source in [fallback, &self.local_base] {
            if let Some(fields) = source.as_object() {
                for (key, value) in fields {
                    if matches!(
                        key.as_str(),
                        "client_heartbeat_session_id" | "client_app_state"
                    ) {
                        continue;
                    }
                    if key == "os_sdk_version" && properties["os"] == "Linux" {
                        continue;
                    }
                    if matches!(
                        key.as_str(),
                        "window_manager" | "display_server" | "distro" | "runtime_environment"
                    ) && properties["os"] != "Linux"
                    {
                        continue;
                    }
                    if !properties.as_object().unwrap().contains_key(key) {
                        properties[key] = value.clone();
                        self.field_sources.insert(
                            key.clone(),
                            if std::ptr::eq(source, fallback) {
                                "cdp_environment".into()
                            } else {
                                "builtin".into()
                            },
                        );
                    }
                }
            }
        }
        if let Some(session) = heartbeat {
            match session {
                Some(id) => {
                    properties["client_heartbeat_session_id"] = id.into();
                }
                None => {
                    properties
                        .as_object_mut()
                        .unwrap()
                        .shift_remove("client_heartbeat_session_id");
                }
            }
            self.field_sources
                .insert("client_heartbeat_session_id".into(), "cdp_session".into());
        }
        if let Some(focused) = focus {
            properties["client_app_state"] = if focused { "focused" } else { "unfocused" }.into();
            self.field_sources
                .insert("client_app_state".into(), "cdp_window".into());
        }
        self.source_mode = SourceMode::Cdp;
        self.degradation_reason = None;
        self.encoded = if properties == *decoded && decode_object(encoded).as_ref() == Some(decoded)
        {
            encoded.into()
        } else {
            encode(&properties)
        };
        self.properties = properties;
    }

    pub fn accept_cdp(&mut self, snapshot: &cdp::Snapshot) -> Result<(), &'static str> {
        if self.source_mode == SourceMode::Simulation {
            // Phoenix simulation owns its local identity. A diagnostic CDP
            // refresh must not replace it with metadata from a real client.
            return Ok(());
        }
        if self.account_id.as_deref() != Some(snapshot.account_id.as_str()) {
            self.use_local(Some("cdp_account_mismatch".into()));
            return Err("cdp_account_mismatch");
        }
        if self.renderer_key.as_deref() != Some(&snapshot.renderer_key) {
            let mut fallback = serde_json::json!({});
            fallback["client_launch_id"] = generate_client_launch_id().into();
            fallback["launch_signature"] =
                signature_from_bytes(*Uuid::new_v4().as_bytes(), snapshot.mod_bits).into();
            self.renderer_fallback = Some(fallback);
            self.renderer_key = Some(snapshot.renderer_key.clone());
        }
        let mut fallback = self.renderer_fallback.clone().unwrap();
        if let Some(fields) = snapshot.fallback.as_object() {
            for (key, value) in fields {
                fallback[key] = value.clone();
            }
        }
        let session = if snapshot.heartbeat_known {
            Some(snapshot.heartbeat_session_id.clone())
        } else if !snapshot
            .decoded
            .as_object()
            .is_some_and(|fields| fields.contains_key("client_heartbeat_session_id"))
        {
            Some(self.local_session.id(now_ms()))
        } else {
            None
        };
        self.apply_cdp(
            &snapshot.base64,
            &snapshot.decoded,
            &fallback,
            session,
            snapshot.focused,
        );
        for key in ["client_launch_id", "launch_signature"] {
            if snapshot.decoded.get(key).is_none() {
                self.field_sources.insert(key.into(), "generated".into());
            }
        }
        if !snapshot.heartbeat_known && session_is_generated(snapshot) {
            self.field_sources
                .insert("client_heartbeat_session_id".into(), "generated".into());
        }
        if !snapshot.heartbeat_known {
            self.degradation_reason = Some("cdp_session_getter_unavailable".into());
        }
        Ok(())
    }

    /// Diagnostics can preview a renderer before login without binding it to requests.
    pub fn refresh_cdp(&mut self, snapshot: &cdp::Snapshot) -> Result<DebugInfo, &'static str> {
        if self.account_id.is_none() {
            let mut preview = self.clone();
            preview.account_id = Some(snapshot.account_id.clone());
            preview.accept_cdp(snapshot)?;
            return Ok(preview.get_debug_info());
        }
        self.accept_cdp(snapshot)?;
        Ok(self.get_debug_info())
    }

    pub fn set_from_remote_js(&mut self, build_number: u64) {
        self.local_base["client_build_number"] = build_number.into();
        self.local_mode = SourceMode::RemoteJs;
        if self.source_mode != SourceMode::Cdp {
            self.use_local(None);
        }
    }

    pub fn use_local(&mut self, reason: Option<String>) {
        self.use_local_at(reason, now_ms());
    }
    fn use_local_at(&mut self, reason: Option<String>, now: u64) {
        self.source_mode = self.local_mode;
        if reason.is_some() {
            self.degradation_reason = reason;
        }
        self.properties = self.local_base.clone();
        let fields = self.properties.as_object_mut().unwrap();
        match self.local_session.id(now) {
            Some(id) => {
                fields.insert("client_heartbeat_session_id".into(), id.into());
            }
            None => {
                fields.shift_remove("client_heartbeat_session_id");
            }
        }
        fields.insert(
            "client_app_state".into(),
            if self.focused { "focused" } else { "unfocused" }.into(),
        );
        self.field_sources = fields
            .keys()
            .map(|key| {
                (
                    key.clone(),
                    Value::from(match key.as_str() {
                        "os"
                        | "os_version"
                        | "os_arch"
                        | "app_arch"
                        | "system_locale"
                        | "os_sdk_version"
                        | "os_version_is_release"
                        | "os_build_revision"
                        | "window_manager"
                        | "display_server"
                        | "distro"
                        | "runtime_environment" => "system",
                        "client_launch_id"
                        | "launch_signature"
                        | "client_heartbeat_session_id"
                        | "client_app_state" => "generated",
                        "client_build_number" if self.local_mode == SourceMode::RemoteJs => {
                            "remote_js"
                        }
                        _ => "builtin",
                    }),
                )
            })
            .collect();
        self.encoded = encode(&self.properties);
        for (key, source) in &self.metadata_sources {
            self.field_sources.insert(key.clone(), source.clone());
        }
    }

    pub fn get_mode(&self) -> SourceMode {
        self.source_mode
    }
    pub fn get_build_number(&self) -> Option<u64> {
        self.properties["client_build_number"].as_u64()
    }
    #[cfg(test)]
    pub fn get_header_profile(&self) -> HeaderProfile {
        self.header_profile.clone()
    }
    pub fn update_header_profile_from_headers(&mut self, headers: &HashMap<String, String>) {
        self.header_profile.apply_headers(headers);
    }
    pub fn get_user_agent_string(&self) -> String {
        self.properties["browser_user_agent"]
            .as_str()
            .unwrap_or_else(|| self.local_base["browser_user_agent"].as_str().unwrap_or(""))
            .into()
    }
    #[cfg(test)]
    pub fn get_super_properties_base64(&self) -> String {
        self.encoded.clone()
    }
    #[cfg(test)]
    pub fn get_super_properties(&self) -> SuperProperties {
        serde_json::from_value(self.properties.clone()).unwrap_or_default()
    }
    pub fn get_client_identity_snapshot(&self) -> ClientIdentity {
        ClientIdentity {
            user_agent: self.get_user_agent_string(),
            client_version: self.properties["client_version"]
                .as_str()
                .map(str::to_string),
            browser_version: self.properties["browser_version"]
                .as_str()
                .unwrap_or("")
                .into(),
            client_build_number: self.get_build_number(),
            native_build_number: self.properties["native_build_number"].as_u64(),
            source: self.source_mode.as_str().into(),
        }
    }
    pub fn request_identity(&mut self) -> RequestIdentity {
        if self.source_mode != SourceMode::Cdp {
            if self.local_mode == SourceMode::Simulation
                && self.simulation_family.as_deref() == Some("phoenix")
            {
                // Phoenix builds launch_signature in the native request
                // context. Freeze the value only in this RequestIdentity so
                // all headers and query parameters for one request agree.
                self.local_base["launch_signature"] = generate_phoenix_launch_signature().into();
            }
            self.use_local(None);
        }
        RequestIdentity {
            properties: self.properties.clone(),
            base64: self.encoded.clone(),
            user_agent: self.get_user_agent_string(),
            heartbeat_session_id: self.properties["client_heartbeat_session_id"]
                .as_str()
                .map(str::to_string),
            ad_session_id: self.client_ad_session_id.clone(),
            header_profile: self.header_profile.clone(),
        }
    }
    /// Retrying a source is not a new renderer launch or a credential change.
    pub fn reset(&mut self) {
        self.degradation_reason = None;
        self.use_local(None);
    }
    pub fn get_debug_info(&self) -> DebugInfo {
        let identity_status = [
            "client_launch_id",
            "launch_signature",
            "client_heartbeat_session_id",
        ]
        .into_iter()
        .map(|key| {
            let status = match self.properties.get(key) {
                None => "omitted",
                Some(Value::Null) => "null",
                _ if self.field_sources.get(key).and_then(Value::as_str) == Some("generated") => {
                    "generated"
                }
                _ => "reused",
            };
            (key.to_string(), Value::from(status))
        })
        .collect();
        DebugInfo {
            x_super_properties_base64: self.encoded.clone(),
            super_properties: self.properties.clone(),
            client_launch_id: self.properties["client_launch_id"]
                .as_str()
                .map(str::to_string),
            client_heartbeat_session_id: self.properties["client_heartbeat_session_id"]
                .as_str()
                .map(str::to_string),
            launch_signature: self.properties.get("launch_signature").cloned(),
            source: self.source_mode.display_name().into(),
            client_identity: self.get_client_identity_snapshot(),
            header_profile: self.header_profile.preview(),
            field_sources: self.field_sources.clone(),
            degradation_reason: self.degradation_reason.clone(),
            heartbeat_storage_error: self.local_session.storage_error,
            identity_status,
        }
    }
}

fn session_is_generated(snapshot: &cdp::Snapshot) -> bool {
    snapshot
        .decoded
        .get("client_heartbeat_session_id")
        .is_none()
}

fn decode_object(encoded: &str) -> Option<Value> {
    let decoded: Value = serde_json::from_slice(&BASE64.decode(encoded).ok()?).ok()?;
    decoded.is_object().then_some(decoded)
}
fn encode(value: &Value) -> String {
    BASE64.encode(serde_json::to_vec(value).expect("JSON property values serialize"))
}

fn reorder_properties<const N: usize>(value: &Value, order: &[&str; N]) -> Value {
    let Some(source) = value.as_object() else {
        return value.clone();
    };
    let mut ordered = Map::new();
    for key in order {
        if let Some(field) = source.get(*key) {
            ordered.insert((*key).to_string(), field.clone());
        }
    }
    for (key, field) in source {
        if !ordered.contains_key(key) {
            ordered.insert(key.clone(), field.clone());
        }
    }
    Value::Object(ordered)
}

fn desktop_user_agent(version: &str, properties: &Value) -> String {
    let architecture = properties["os_arch"].as_str().unwrap_or("x64");
    let platform = match properties["os"].as_str().unwrap_or("") {
        "Windows" => {
            if architecture == "arm64" {
                "Windows NT 10.0; Win64; arm64".into()
            } else if architecture == "ia32" {
                "Windows NT 10.0".into()
            } else {
                "Windows NT 10.0; Win64; x64".into()
            }
        }
        "Mac OS X" => "Macintosh; Intel Mac OS X 10_15_7".into(),
        _ => format!(
            "X11; Linux {}",
            if architecture == "x64" {
                "x86_64"
            } else {
                architecture
            }
        ),
    };
    format!("Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) discord/{version} Chrome/{DEFAULT_CHROME_VERSION} Electron/{DEFAULT_ELECTRON_VERSION} Safari/537.36")
}

fn simulation_user_agent(metadata: &SimulationClientMetadata, properties: &Value) -> String {
    let architecture = properties["os_arch"].as_str().unwrap_or("x64");
    let platform = match properties["os"].as_str().unwrap_or("") {
        "Windows" => {
            if architecture == "arm64" {
                "Windows NT 10.0; Win64; arm64"
            } else if architecture == "ia32" {
                "Windows NT 10.0"
            } else {
                "Windows NT 10.0; Win64; x64"
            }
        }
        "Mac OS X" => "Macintosh; Intel Mac OS X 10_15_7",
        _ => "X11; Linux x86_64",
    };

    // Phoenix uses the same desktop UA template as Electron. Its captured
    // browser version is 44.12.1, so use that value for both embedded browser
    // components when a Phoenix catalog entry does not split them out.
    let chrome = metadata.chrome_version.as_deref().unwrap_or_else(|| {
        if metadata.family == "phoenix" {
            if metadata.browser_version.is_empty() {
                PHOENIX_2_0_102170_BROWSER_VERSION
            } else {
                metadata.browser_version.as_str()
            }
        } else {
            DEFAULT_CHROME_VERSION
        }
    });
    let electron = metadata.electron_version.as_deref().unwrap_or_else(|| {
        if metadata.family == "phoenix" {
            if metadata.browser_version.is_empty() {
                PHOENIX_2_0_102170_BROWSER_VERSION
            } else {
                metadata.browser_version.as_str()
            }
        } else {
            DEFAULT_ELECTRON_VERSION
        }
    });
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) discord/{} Chrome/{chrome} Electron/{electron} Safari/537.36",
        metadata.client_version
    )
}

fn local_properties(launch: &str, signature: &str) -> Value {
    let os = if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "Mac OS X"
    } else {
        "Linux"
    };
    let release = environment::release();
    let mut fields = Map::new();
    // Keep insertion order stable for consistent encoding.
    for (key, value) in [
        ("os", Value::from(os)),
        ("browser", "Discord Client".into()),
        ("release_channel", "stable".into()),
        ("client_version", DEFAULT_CLIENT_VERSION.into()),
        ("os_version", release.clone().into()),
        ("os_arch", environment::os_arch().into()),
        ("app_arch", environment::arch(std::env::consts::ARCH).into()),
        ("system_locale", environment::locale().into()),
        ("has_client_mods", false.into()),
        ("client_launch_id", launch.into()),
    ] {
        fields.insert(key.into(), value);
    }
    let ua = desktop_user_agent(DEFAULT_CLIENT_VERSION, &Value::Object(fields.clone()));
    fields.insert("browser_user_agent".into(), ua.into());
    fields.insert("browser_version".into(), DEFAULT_ELECTRON_VERSION.into());
    environment::platform_fields(&mut fields);
    if let Some(sdk) = release
        .split('.')
        .nth(if cfg!(windows) { 2 } else { 0 })
        .filter(|_| os != "Linux")
    {
        fields.insert("os_sdk_version".into(), sdk.into());
    }
    fields.insert(
        "client_build_number".into(),
        DEFAULT_CLIENT_BUILD_NUMBER.into(),
    );
    fields.insert(
        "native_build_number".into(),
        DEFAULT_NATIVE_BUILD_NUMBER.into(),
    );
    fields.insert("client_event_source".into(), Value::Null);
    fields.insert("launch_signature".into(), signature.into());
    Value::Object(fields)
}

impl Default for XSuperPropertiesManager {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugInfo {
    pub x_super_properties_base64: String,
    pub super_properties: Value,
    pub client_launch_id: Option<String>,
    pub client_heartbeat_session_id: Option<String>,
    pub launch_signature: Option<Value>,
    pub source: String,
    pub client_identity: ClientIdentity,
    pub header_profile: HeaderProfilePreview,
    pub field_sources: Map<String, Value>,
    pub degradation_reason: Option<String>,
    pub heartbeat_storage_error: bool,
    pub identity_status: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/super-properties.json")).unwrap()
    }

    fn fixture_manager() -> XSuperPropertiesManager {
        let mut manager = XSuperPropertiesManager::new();
        let properties = fixture()["desktop"]["properties"].clone();
        manager
            .local_base
            .as_object_mut()
            .unwrap()
            .retain(|key, _| properties.get(key).is_some());
        manager
    }

    fn windows_local_properties_fixture() -> Value {
        let mut fields = Map::new();
        for (key, value) in [
            ("os", Value::from("Windows")),
            ("browser", Value::from("Discord Client")),
            ("release_channel", Value::from("stable")),
            ("client_version", Value::from("1.0.9274")),
            ("os_version", Value::from("10.0.19045")),
            ("os_arch", Value::from("x64")),
            ("app_arch", Value::from("x64")),
            ("system_locale", Value::from("en-US")),
            ("has_client_mods", Value::from(false)),
            (
                "client_launch_id",
                Value::from("47a06808-ee58-4cf9-ae44-0bd8dca33055"),
            ),
            ("browser_user_agent", Value::from("fixture-user-agent")),
            ("browser_version", Value::from("44.12.1")),
            ("os_sdk_version", Value::from("19045")),
            ("client_build_number", Value::from(696846u64)),
            ("native_build_number", Value::from(101645u64)),
            ("client_event_source", Value::Null),
            (
                "launch_signature",
                Value::from("47a06808-ee58-4cf9-ae44-0bd8dca33055"),
            ),
        ] {
            fields.insert(key.into(), value);
        }
        Value::Object(fields)
    }

    fn snapshot(account: &str, renderer: &str) -> cdp::Snapshot {
        cdp::Snapshot {
            base64: fixture()["desktop"]["base64"].as_str().unwrap().into(),
            decoded: fixture()["desktop"]["properties"].clone(),
            fallback: serde_json::json!({}),
            focused: Some(true),
            heartbeat_known: true,
            heartbeat_session_id: Some("test-session".into()),
            account_id: account.into(),
            renderer_key: renderer.into(),
            mod_bit_indices: vec![],
            mod_bits: 0,
            module_ids: serde_json::json!({}),
            native_desktop: true,
        }
    }

    #[test]
    fn launch_signature_applies_each_environment_flag_with_nonzero_randomness() {
        for case in fixture()["signatures"].as_array().unwrap() {
            let bits = case["bits"]
                .as_array()
                .unwrap()
                .iter()
                .fold(0, |mask, bit| {
                    mask | (1u128 << (127 - bit.as_u64().unwrap()))
                });
            assert_eq!(
                signature_from_bytes([255; 16], bits),
                case["expected"].as_str().unwrap()
            );
        }
    }

    #[test]
    fn phoenix_launch_signature_matches_runtime_vectors() {
        let cases = [
            (
                [
                    0x55, 0x30, 0xa3, 0xdc, 0xd8, 0x0b, 0x44, 0xee, 0xf9, 0xac, 0x58, 0xee, 0x08,
                    0x68, 0xa0, 0x47,
                ],
                "47206808-e648-44f9-8e44-0b98dca33055",
            ),
            (
                [
                    0x8e, 0x2f, 0x02, 0x44, 0xf0, 0xc2, 0x6f, 0x9c, 0x8b, 0x53, 0x12, 0xe0, 0x7a,
                    0xaf, 0x23, 0x55,
                ],
                "5523af6a-e002-438b-9c6e-c2b04402278e",
            ),
            (
                [
                    0x37, 0x66, 0x46, 0x04, 0xb2, 0x94, 0xbb, 0xf4, 0x77, 0xbe, 0x6d, 0xd3, 0x6a,
                    0x89, 0x52, 0x74,
                ],
                "7452896a-d36d-4677-943a-94b204466637",
            ),
        ];

        for (raw, expected) in cases {
            assert_eq!(phoenix_signature_from_bytes(raw), expected);
        }
    }

    #[test]
    fn phoenix_launch_signature_clears_all_twelve_mask_positions() {
        let signature = phoenix_signature_from_bytes([0xff; 16]);
        let uuid = Uuid::parse_str(&signature).unwrap();
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.get_variant(), uuid::Variant::RFC4122);
        for bit in PHOENIX_LAUNCH_SIGNATURE_CLEAR_BITS {
            assert_eq!((uuid.as_u128() >> (127 - bit)) & 1, 0, "bit {bit}");
        }
    }

    #[test]
    fn property_encoding_preserves_order_unicode_and_null_values() {
        let fixture = fixture();
        let desktop = &fixture["desktop"];
        assert_eq!(
            encode(&desktop["properties"]),
            desktop["base64"].as_str().unwrap()
        );
        assert_eq!(desktop["properties"]["custom_text"], "中文测试");
        let mut manager = fixture_manager();
        manager.set_from_cdp(desktop["base64"].as_str().unwrap(), &desktop["properties"]);
        assert_eq!(manager.encoded, desktop["base64"].as_str().unwrap());
        assert_eq!(manager.properties["launch_signature"], Value::Null);
        assert_eq!(manager.properties["client_launch_id"], "test-launch-id");
        assert_eq!(
            manager.properties["client_heartbeat_session_id"],
            "test-session"
        );
    }

    #[test]
    fn captured_bytes_unknown_fields_and_key_order_are_preserved() {
        let mut properties = fixture()["desktop"]["properties"].clone();
        properties["future_field"] = serde_json::json!({"emoji":"🍃", "nested":null});
        let raw = BASE64.encode(serde_json::to_string_pretty(&properties).unwrap());
        let mut manager = fixture_manager();
        manager.set_from_cdp(&raw, &properties);
        assert_eq!(manager.encoded, raw);
        assert_eq!(manager.properties, properties);
        manager.apply_cdp(&raw, &properties, &Value::Null, Some(None), Some(false));
        let encoded: Value = decode_object(&manager.encoded).unwrap();
        assert_eq!(encoded["future_field"], properties["future_field"]);
        assert!(encoded.get("client_heartbeat_session_id").is_none());
        assert_eq!(encoded["client_app_state"], "unfocused");
        assert_eq!(encoded.as_object().unwrap().keys().next().unwrap(), "os");
    }

    #[test]
    fn cdp_account_renderer_failure_and_retry_boundaries() {
        let mut manager = fixture_manager().candidate("credential".into());
        manager.authenticate("account-a".into());
        let local_launch = manager.local_base["client_launch_id"].clone();
        assert!(manager
            .accept_cdp(&snapshot("account-b", "renderer-1"))
            .is_err());
        assert_eq!(manager.properties["client_launch_id"], local_launch);
        let captured = snapshot("account-a", "renderer-1");
        manager.accept_cdp(&captured).unwrap();
        assert_eq!(manager.encoded, captured.base64);
        manager.use_local(Some("disconnected".into()));
        assert_eq!(manager.properties["client_launch_id"], local_launch);
        manager.accept_cdp(&captured).unwrap();
        assert_eq!(manager.properties["client_launch_id"], "test-launch-id");
        let mut missing = captured.clone();
        missing
            .decoded
            .as_object_mut()
            .unwrap()
            .shift_remove("launch_signature");
        manager.accept_cdp(&missing).unwrap();
        let generated = manager.properties["launch_signature"].clone();
        manager.reset();
        manager.accept_cdp(&missing).unwrap();
        assert_eq!(manager.properties["launch_signature"], generated);
        missing.renderer_key = "renderer-2".into();
        manager.accept_cdp(&missing).unwrap();
        assert_ne!(manager.properties["launch_signature"], generated);
    }

    #[test]
    fn cdp_missing_and_intentionally_absent_sessions_differ() {
        let mut manager = XSuperPropertiesManager::new().candidate("credential".into());
        manager.set_focused(true);
        manager.authenticate("account-a".into());
        let mut captured = snapshot("account-a", "renderer-1");
        captured
            .decoded
            .as_object_mut()
            .unwrap()
            .shift_remove("client_heartbeat_session_id");
        captured.heartbeat_session_id = None;
        manager.accept_cdp(&captured).unwrap();
        assert!(manager
            .properties
            .get("client_heartbeat_session_id")
            .is_none());
        captured.heartbeat_known = false;
        manager.accept_cdp(&captured).unwrap();
        assert_eq!(
            manager.request_identity().heartbeat_session_id,
            manager.local_session.id(now_ms())
        );
        assert_eq!(
            manager.field_sources["client_heartbeat_session_id"],
            "generated"
        );
    }

    #[test]
    fn unauthenticated_cdp_refresh_is_a_read_only_preview() {
        let mut manager = fixture_manager();
        let original = manager.request_identity().base64;
        let captured = snapshot("account-a", "renderer-1");
        let preview = manager.refresh_cdp(&captured).unwrap();
        assert_eq!(preview.x_super_properties_base64, captured.base64);
        assert_eq!(preview.super_properties, captured.decoded);
        assert_eq!(preview.source, SourceMode::Cdp.display_name());
        assert!(manager.account_id.is_none());
        assert_eq!(manager.request_identity().base64, original);
        let mut candidate = manager.candidate("credential".into());
        candidate.authenticate("account-b".into());
        assert!(candidate.refresh_cdp(&captured).is_err());
        assert_ne!(candidate.request_identity().base64, captured.base64);
    }

    #[test]
    fn candidates_isolate_ad_sessions_across_credentials() {
        let manager = fixture_manager();
        let first = manager.candidate("credential-a".into());
        let same = first.candidate("credential-a".into());
        let second = first.candidate("credential-b".into());
        assert_eq!(first.client_ad_session_id, same.client_ad_session_id);
        assert_ne!(first.client_ad_session_id, second.client_ad_session_id);
        assert_eq!(
            first.local_base["client_launch_id"],
            second.local_base["client_launch_id"]
        );
    }

    #[test]
    fn linux_cdp_does_not_inherit_windows_sdk() {
        let mut manager = XSuperPropertiesManager::new();
        let mut properties = fixture()["desktop"]["properties"].clone();
        properties["os"] = "Linux".into();
        properties
            .as_object_mut()
            .unwrap()
            .shift_remove("os_sdk_version");
        manager.set_from_cdp(&encode(&properties), &properties);
        assert!(manager.properties.get("os_sdk_version").is_none());
    }

    #[test]
    fn windows_cdp_does_not_inherit_linux_platform_fields() {
        let mut manager = fixture_manager();
        for key in [
            "window_manager",
            "display_server",
            "distro",
            "runtime_environment",
        ] {
            manager.local_base[key] = "synthetic-linux-value".into();
        }
        let captured = snapshot("account", "renderer");
        manager.set_from_cdp(&captured.base64, &captured.decoded);
        assert_eq!(manager.request_identity().base64, captured.base64);
    }

    #[test]
    fn auth_focus_and_refresh_keep_distinct_lifetimes() {
        let manager = XSuperPropertiesManager::new();
        let mut candidate = manager.candidate("credential".into());
        assert!(candidate.request_identity().heartbeat_session_id.is_none());
        candidate.set_focused(true);
        candidate.authenticate("account-a".into());
        let session = candidate.request_identity().heartbeat_session_id.unwrap();
        candidate.reset();
        assert_eq!(
            candidate.request_identity().heartbeat_session_id,
            Some(session)
        );
        candidate.set_focused(false);
        assert_eq!(
            candidate.request_identity().properties["client_app_state"],
            "unfocused"
        );
        candidate.logout().unwrap();
        assert!(candidate.request_identity().heartbeat_session_id.is_none());
        assert_eq!(
            candidate.properties["client_launch_id"],
            manager.properties["client_launch_id"]
        );
        assert_eq!(
            candidate.properties["launch_signature"],
            manager.properties["launch_signature"]
        );
    }

    #[test]
    fn failed_candidate_cannot_overwrite_persisted_session() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let path = dir.join("session.json");
        let mut current = XSuperPropertiesManager::new();
        current.configure_storage(path.clone());
        current.credential = Some("credential-a".into());
        current.set_focused(true);
        current.authenticate("account-a".into());
        let original = std::fs::read(&path).unwrap();
        let mut candidate = current.candidate("credential-b".into());
        candidate.authenticate("account-b".into());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        candidate.commit(&current);
        assert_ne!(std::fs::read(&path).unwrap(), original);
        candidate.logout().unwrap();
        assert!(!path.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_generate_clean_launch_signature() {
        let signature = generate_clean_launch_signature();

        // Verify it is a valid UUID format
        assert!(Uuid::parse_str(&signature).is_ok());

        // Verify detection bits are cleared
        let uuid = Uuid::parse_str(&signature).unwrap();
        let uuid_int = uuid.as_u128();
        assert_eq!(uuid_int & CLIENT_MOD_DETECTION_BITS, 0);
    }

    #[test]
    fn test_super_properties_serialization() {
        let props = SuperProperties::default();
        let json = serde_json::to_string(&props).unwrap();

        // Verify has_client_mods is false
        assert!(json.contains("\"has_client_mods\":false"));
    }

    #[test]
    fn test_manager_generates_unique_ids() {
        let manager1 = XSuperPropertiesManager::new();
        let manager2 = XSuperPropertiesManager::new();

        // Each manager creation should generate different IDs
        assert_ne!(
            manager1.local_base["client_launch_id"],
            manager2.local_base["client_launch_id"]
        );
        assert_ne!(
            manager1.local_base["launch_signature"],
            manager2.local_base["launch_signature"]
        );
    }

    #[test]
    fn test_base64_encoding() {
        let manager = XSuperPropertiesManager::new();
        let base64 = manager.get_super_properties_base64();

        // Verify it can be correctly decoded
        let decoded = BASE64.decode(&base64).unwrap();
        let json_str = String::from_utf8(decoded).unwrap();
        let props: SuperProperties = serde_json::from_str(&json_str).unwrap();

        assert_eq!(
            props.os,
            if cfg!(windows) {
                "Windows"
            } else if cfg!(target_os = "macos") {
                "Mac OS X"
            } else {
                "Linux"
            }
        );
        assert!(props.launch_signature.is_some());
    }

    #[test]
    fn client_identity_keeps_user_agent_and_xsp_in_sync() {
        let mut manager = XSuperPropertiesManager::new();
        manager.set_client_info("1.0.9241".to_string(), Some(83924));
        manager.set_from_remote_js(562538);

        let identity = manager.get_client_identity_snapshot();
        let props = manager.get_super_properties();

        assert_eq!(identity.user_agent, props.browser_user_agent);
        assert_eq!(identity.client_version, props.client_version);
        assert!(identity.user_agent.contains("discord/1.0.9241"));
        assert_eq!(identity.client_build_number, Some(562538));
        assert_eq!(identity.native_build_number, Some(83924));
    }

    #[test]
    fn phoenix_simulation_profile_is_local_and_resettable() {
        let mut manager = XSuperPropertiesManager::new();
        manager.local_base = windows_local_properties_fixture();
        manager.use_local(None);
        let profile = SimulationClientMetadata {
            id: "phoenix-2.0.102170".into(),
            family: "phoenix".into(),
            label: "Phoenix 2.0.102170".into(),
            client_version: "2.0.102170".into(),
            client_build_number: 698224,
            native_build_number: 102170,
            chrome_version: None,
            electron_version: None,
            browser_version: PHOENIX_2_0_102170_BROWSER_VERSION.into(),
        };

        manager.set_simulation_client_info(&profile);
        manager.set_focused(true);
        manager.credential = Some("phoenix-credential".into());
        manager.authenticate("phoenix-account".into());
        assert_eq!(manager.get_mode(), SourceMode::Simulation);
        let identity = manager.request_identity();
        assert_eq!(identity.properties["client_version"], "2.0.102170");
        assert_eq!(identity.properties["client_build_number"], 698224);
        assert_eq!(identity.properties["native_build_number"], 102170);
        assert_eq!(identity.properties["browser_version"], "44.12.1");
        assert!(identity
            .user_agent
            .contains("discord/2.0.102170 Chrome/44.12.1 Electron/44.12.1"));
        assert_eq!(
            identity
                .properties
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec![
                "os",
                "browser",
                "release_channel",
                "client_version",
                "os_version",
                "os_version_is_release",
                "os_arch",
                "app_arch",
                "system_locale",
                "has_client_mods",
                "client_launch_id",
                "browser_user_agent",
                "browser_version",
                "os_sdk_version",
                "client_build_number",
                "native_build_number",
                "os_build_revision",
                "client_event_source",
                "launch_signature",
                "client_heartbeat_session_id",
                "client_app_state",
            ]
        );
        let fields = identity.properties.as_object().unwrap();
        assert!(fields["os"].is_string());
        assert!(fields["browser"].is_string());
        assert!(fields["has_client_mods"].is_boolean());
        assert!(fields["client_build_number"].is_number());
        assert!(fields["native_build_number"].is_number());
        assert!(fields["os_version_is_release"].is_boolean());
        assert!(fields["os_build_revision"].is_null());
        assert!(fields["client_event_source"].is_null());
        assert!(fields["client_launch_id"].is_string());
        assert!(fields["launch_signature"].is_string());
        assert!(fields["client_heartbeat_session_id"].is_string());
        assert!(fields["client_app_state"].is_string());
        let encoded = BASE64.decode(&identity.base64).unwrap();
        assert_eq!(
            encoded,
            serde_json::to_vec(&identity.properties).unwrap(),
            "Phoenix uses standard Base64 over compact ordered JSON"
        );
        assert_eq!(
            identity.properties["launch_signature"]
                .as_str()
                .unwrap()
                .len(),
            36
        );
        assert_eq!(
            Uuid::parse_str(identity.properties["launch_signature"].as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );
        assert_eq!(
            Uuid::parse_str(identity.properties["client_launch_id"].as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );

        manager.clear_simulation_client_info();
        assert_eq!(manager.get_mode(), SourceMode::Default);
        assert_eq!(
            manager.request_identity().properties["client_version"],
            DEFAULT_CLIENT_VERSION
        );
    }

    #[test]
    fn phoenix_request_context_rotates_signature_without_masking_launch_id() {
        let mut manager = XSuperPropertiesManager::new();
        let profile = SimulationClientMetadata {
            id: "phoenix-2.0.102170".into(),
            family: "phoenix".into(),
            label: "Phoenix 2.0.102170".into(),
            client_version: "2.0.102170".into(),
            client_build_number: 698224,
            native_build_number: 102170,
            chrome_version: None,
            electron_version: None,
            browser_version: PHOENIX_2_0_102170_BROWSER_VERSION.into(),
        };
        manager.set_simulation_client_info(&profile);

        let first = manager.request_identity();
        let second = manager.request_identity();
        assert_ne!(
            first.properties["launch_signature"],
            second.properties["launch_signature"]
        );
        assert_eq!(
            first.properties["client_launch_id"],
            second.properties["client_launch_id"]
        );

        for identity in [first, second] {
            let signature =
                Uuid::parse_str(identity.properties["launch_signature"].as_str().unwrap())
                    .unwrap()
                    .as_u128();
            assert_eq!(signature & CLIENT_MOD_DETECTION_BITS, 0);
        }
    }

    #[test]
    fn cdp_snapshot_can_replace_a_stale_simulation_candidate() {
        let mut manager = XSuperPropertiesManager::new();
        let profile = SimulationClientMetadata {
            id: "phoenix-2.0.102170".into(),
            family: "phoenix".into(),
            label: "Phoenix 2.0.102170".into(),
            client_version: "2.0.102170".into(),
            client_build_number: 698224,
            native_build_number: 102170,
            chrome_version: None,
            electron_version: None,
            browser_version: PHOENIX_2_0_102170_BROWSER_VERSION.into(),
        };
        manager.set_simulation_client_info(&profile);
        manager.account_id = Some("account-a".into());
        let captured = snapshot("account-a", "renderer-cdp");
        manager.set_from_cdp(&captured.base64, &captured.decoded);

        manager.accept_cdp(&captured).unwrap();

        assert_eq!(manager.get_mode(), SourceMode::Cdp);
        assert_eq!(
            manager.get_super_properties().client_version.as_deref(),
            captured.decoded["client_version"].as_str()
        );
    }

    #[test]
    fn clearing_simulation_restores_captured_cdp_metadata() {
        let mut manager = XSuperPropertiesManager::new();
        let captured = snapshot("account-a", "renderer-cdp");
        manager.account_id = Some("account-a".into());
        manager.set_from_cdp(&captured.base64, &captured.decoded);
        let captured_properties = manager.properties.clone();
        let profile = SimulationClientMetadata {
            id: "phoenix-2.0.102170".into(),
            family: "phoenix".into(),
            label: "Phoenix 2.0.102170".into(),
            client_version: "2.0.102170".into(),
            client_build_number: 698224,
            native_build_number: 102170,
            chrome_version: None,
            electron_version: None,
            browser_version: PHOENIX_2_0_102170_BROWSER_VERSION.into(),
        };

        manager.set_simulation_client_info(&profile);
        manager.clear_simulation_client_info();

        assert_eq!(manager.get_mode(), SourceMode::Cdp);
        assert_eq!(manager.properties, captured_properties);
    }

    #[test]
    fn real_client_refresh_removes_simulation_browser_metadata() {
        let mut manager = XSuperPropertiesManager::new();
        let profile = SimulationClientMetadata {
            id: "phoenix-2.0.102170".into(),
            family: "phoenix".into(),
            label: "Phoenix 2.0.102170".into(),
            client_version: "2.0.102170".into(),
            client_build_number: 698224,
            native_build_number: 102170,
            chrome_version: None,
            electron_version: None,
            browser_version: PHOENIX_2_0_102170_BROWSER_VERSION.into(),
        };

        manager.set_simulation_client_info(&profile);
        manager.set_client_info("1.0.9274".into(), Some(101645));

        assert_eq!(manager.get_mode(), SourceMode::Default);
        assert_eq!(
            manager.properties["browser_version"],
            DEFAULT_ELECTRON_VERSION
        );
        assert!(!manager
            .get_user_agent_string()
            .contains("discord/2.0.102170"));
    }

    #[test]
    fn uuid_v4_little_endian_vector_keeps_launch_id_unmasked() {
        let raw = [
            0x55, 0x30, 0xa3, 0xdc, 0xd8, 0x0b, 0x44, 0xee, 0xf9, 0xac, 0x58, 0xee, 0x08, 0x68,
            0xa0, 0x47,
        ];
        assert_eq!(
            uuid_v4_from_little_endian_bytes(raw),
            "47a06808-ee58-4cf9-ae44-0bd8dca33055"
        );
        assert_ne!(
            Uuid::parse_str(&uuid_v4_from_little_endian_bytes(raw))
                .unwrap()
                .as_u128()
                & CLIENT_MOD_DETECTION_BITS,
            0
        );
    }

    #[test]
    fn cdp_header_profile_redacts_installation_id_in_preview() {
        let mut manager = XSuperPropertiesManager::new();
        let headers = HashMap::from([
            (
                "x-discord-timezone".to_string(),
                "Asia/Shanghai".to_string(),
            ),
            ("x-discord-locale".to_string(), "en-US".to_string()),
            (
                "accept-language".to_string(),
                "en-US,zh-Hans-CN;q=0.9".to_string(),
            ),
            (
                "x-installation-id".to_string(),
                "installation-secret".to_string(),
            ),
        ]);

        manager.update_header_profile_from_headers(&headers);
        let profile = manager.get_header_profile();
        let preview = profile.preview();

        assert_eq!(
            profile.installation_id.as_deref(),
            Some("installation-secret")
        );
        assert!(preview.installation_id_present);
        assert_eq!(preview.installation_id_source, "cdp");
        assert_eq!(preview.timezone, "Asia/Shanghai");
    }
}
