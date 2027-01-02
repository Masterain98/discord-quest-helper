//! Local client metadata probing for Phoenix and legacy Electron simulation.
//!
//! Installation paths come from the existing desktop-client discovery layer.
//! This module only reads version directories and small metadata files below
//! those already-discovered installation roots. It never scans the home
//! directory or modifies an installed client.

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use crate::super_properties::SimulationClientMetadata as SimulationClientVersion;

static CLIENT_VERSIONS: Lazy<Vec<SimulationClientVersion>> = Lazy::new(|| {
    serde_json::from_str(include_str!("../../src/data/discord-client-versions.json"))
        .expect("discord client simulation catalog must be valid JSON")
});

static DETECTED_VERSIONS: Lazy<Mutex<Vec<SimulationClientVersion>>> =
    Lazy::new(|| Mutex::new(Vec::new()));

const SIMULATION_EXECUTABLE_NAMES: [&str; 8] = [
    "Discord.exe",
    "DiscordPTB.exe",
    "DiscordCanary.exe",
    "Discord",
    "discord",
    "discord-phoenix.exe",
    "discord-phoenix",
    "Phoenix.exe",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SimulationClientProbe {
    pub profiles: Vec<SimulationClientVersion>,
    pub source: String,
    pub primary_version_id: Option<String>,
    pub paths: Vec<String>,
    pub error: Option<String>,
}

pub fn all_versions() -> &'static [SimulationClientVersion] {
    CLIENT_VERSIONS.as_slice()
}

fn known_versions() -> Vec<SimulationClientVersion> {
    let mut versions = all_versions().to_vec();
    for detected in DETECTED_VERSIONS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
    {
        if let Some(existing) = versions
            .iter_mut()
            .find(|version| version.id == detected.id)
        {
            *existing = detected.clone();
        } else {
            versions.push(detected.clone());
        }
    }
    versions
}

pub fn find_version(version_id: &str) -> Option<SimulationClientVersion> {
    known_versions()
        .into_iter()
        .find(|version| version.id == version_id)
}

#[tauri::command]
pub fn get_simulation_client_versions() -> Vec<SimulationClientVersion> {
    known_versions()
}

#[tauri::command]
pub fn get_simulation_client_probe() -> SimulationClientProbe {
    let probe = probe_local_clients();
    *DETECTED_VERSIONS
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = probe.profiles.clone();
    probe
}

/// Validate and apply a catalog or previously detected profile to local
/// request identity. The caller may continue using the static catalog when
/// probing fails or when a simulated archive is explicitly selected.
#[tauri::command]
pub fn set_simulation_client_version(
    version_id: String,
) -> Result<SimulationClientVersion, String> {
    let version = find_version(version_id.trim())
        .ok_or_else(|| format!("Unknown simulation client version: {version_id}"))?;
    crate::SUPER_PROPERTIES_MANAGER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .set_simulation_client_info(&version);
    Ok(version)
}

#[tauri::command]
pub fn clear_simulation_client_version(expected_client_id: Option<String>) {
    let mut manager = crate::SUPER_PROPERTIES_MANAGER
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    manager.clear_simulation_client_info_if(expected_client_id.as_deref());
}

fn probe_local_clients() -> SimulationClientProbe {
    let (installations, discovery_errors) =
        discord_cdp_launch_core::discover_client_installations();
    let mut candidates = Vec::new();
    let mut seen_paths = HashSet::new();

    // Keep the normal Electron discovery as one input, but do not make it the
    // gate for Phoenix. A Phoenix-only channel can be absent from the shared
    // launcher discovery because it has no app-* directory or uses a native
    // executable name that the launcher does not recognize.
    for root in known_discord_roots() {
        collect_candidates_from_root(&root, 0, &mut candidates, &mut seen_paths);
    }

    for installation in &installations {
        let Some(executable) =
            crate::discord_cdp_commands::installation_executable_path(installation)
        else {
            continue;
        };
        add_candidate(executable, &mut candidates, &mut seen_paths);

        let Some(root) = installation_root(executable) else {
            continue;
        };
        collect_candidates_from_root(root, 0, &mut candidates, &mut seen_paths);
    }

    let mut profiles = Vec::new();
    let mut paths = Vec::new();
    for candidate in candidates {
        if let Some((profile, path)) = profile_from_executable(&candidate) {
            if !profiles
                .iter()
                .any(|existing: &SimulationClientVersion| existing.id == profile.id)
            {
                profiles.push(profile);
                paths.push(path.to_string_lossy().into_owned());
            }
        }
    }
    profiles.sort_by(|left, right| {
        (left.family != "phoenix")
            .cmp(&(right.family != "phoenix"))
            .then_with(|| compare_versions(&right.client_version, &left.client_version))
    });
    let primary_version_id = profiles.first().map(|profile| profile.id.clone());
    let error = if profiles.is_empty() && !discovery_errors.is_empty() {
        Some(discovery_errors.join(" "))
    } else {
        None
    };
    SimulationClientProbe {
        source: if profiles.is_empty() {
            "static".into()
        } else {
            "local".into()
        },
        profiles,
        primary_version_id,
        paths,
        error,
    }
}

fn add_candidate(path: &Path, candidates: &mut Vec<PathBuf>, seen_paths: &mut HashSet<String>) {
    let key = path.to_string_lossy().to_ascii_lowercase();
    if seen_paths.insert(key) {
        candidates.push(path.to_path_buf());
    }
}

fn known_discord_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut add = |path: PathBuf| {
        if !roots.iter().any(|existing| existing == &path) {
            roots.push(path);
        }
    };

    #[cfg(windows)]
    {
        for variable in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = std::env::var_os(variable) {
                for channel in ["Discord", "DiscordPTB", "DiscordCanary"] {
                    add(PathBuf::from(&base).join(channel));
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        for base in [
            Some(PathBuf::from("/Applications")),
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications")),
        ]
        .into_iter()
        .flatten()
        {
            for bundle in ["Discord.app", "Discord PTB.app", "Discord Canary.app"] {
                add(base.join(bundle));
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for root in ["/usr/bin", "/usr/local/bin", "/opt", "/usr/share"] {
            add(PathBuf::from(root));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            for relative in [
                ".local/bin",
                ".local/opt",
                ".local/share",
                ".config/discord",
                ".config/Discord",
            ] {
                add(home.join(relative));
            }
        }
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            add(PathBuf::from(&config).join("discord"));
            add(PathBuf::from(config).join("Discord"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            for directory in std::env::split_paths(&path) {
                add(directory);
            }
        }
    }

    roots
}

fn collect_candidates_from_root(
    root: &Path,
    depth: usize,
    candidates: &mut Vec<PathBuf>,
    seen_paths: &mut HashSet<String>,
) {
    if root.is_file() {
        add_candidate(root, candidates, seen_paths);
        return;
    }
    if !root.is_dir() {
        return;
    }

    if root
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
    {
        let macos_root = root.join("Contents").join("MacOS");
        collect_candidates_from_root(&macos_root, depth + 1, candidates, seen_paths);
    }

    for executable_name in SIMULATION_EXECUTABLE_NAMES {
        let candidate = root.join(executable_name);
        if candidate.is_file() {
            add_candidate(&candidate, candidates, seen_paths);
        }
    }

    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("app-") || name.starts_with("phoenix-") {
            for executable_name in SIMULATION_EXECUTABLE_NAMES {
                let candidate = path.join(executable_name);
                if candidate.is_file() {
                    add_candidate(&candidate, candidates, seen_paths);
                }
            }
        } else if depth < 2 && is_known_channel_root(&name) {
            collect_candidates_from_root(&path, depth + 1, candidates, seen_paths);
        }
    }
}

fn is_known_channel_root(name: &str) -> bool {
    matches!(
        name,
        "discord"
            | "discordptb"
            | "discordcanary"
            | "discord.app"
            | "discord ptb.app"
            | "discord canary.app"
    )
}

fn installation_root(executable: &Path) -> Option<&Path> {
    for ancestor in executable.ancestors() {
        let Some(name) = ancestor.file_name() else {
            continue;
        };
        let name = name.to_string_lossy().to_ascii_lowercase();
        if name.starts_with("app-") || name.starts_with("phoenix-") {
            return ancestor.parent();
        }
    }
    executable.parent()
}

#[derive(Default)]
struct LocalFields {
    version: Option<String>,
    family: Option<String>,
    client_build_number: Option<u64>,
    native_build_number: Option<u64>,
    chrome_version: Option<String>,
    electron_version: Option<String>,
    browser_version: Option<String>,
}

fn profile_from_executable(executable: &Path) -> Option<(SimulationClientVersion, PathBuf)> {
    let (path_family, path_version) = family_and_version(executable)?;
    let mut fields = LocalFields::default();
    let root =
        installation_root(executable).unwrap_or_else(|| executable.parent().unwrap_or(executable));
    let version_dir = executable.parent().unwrap_or(root);
    let mut metadata_bases = vec![version_dir.to_path_buf(), root.to_path_buf()];
    for ancestor in executable.ancestors().skip(1).take(3) {
        if !metadata_bases.iter().any(|base| base == ancestor) {
            metadata_bases.push(ancestor.to_path_buf());
        }
    }
    for base in metadata_bases {
        for relative in [
            "resources/build_info.json",
            "resources/build-info.json",
            "resources/version.json",
            "build_info.json",
            "version.json",
        ] {
            if let Ok(raw) = fs::read_to_string(base.join(relative)) {
                if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                    merge_local_fields(&mut fields, &value);
                }
            }
        }
    }

    let metadata_version = fields.version.clone();
    let version = metadata_version.clone().or(path_version.clone());
    let mut family = path_family.to_string();
    if path_family == "electron"
        && path_version.is_none()
        && fields.family.as_deref() == Some("phoenix")
    {
        family = "phoenix".into();
    }
    let version = version?;
    let static_profile = all_versions()
        .iter()
        .find(|profile| profile.family == family && profile.client_version == version);
    let mut profile = if let Some(static_profile) = static_profile {
        static_profile.clone()
    } else {
        // Unknown versions are only trusted when the local metadata supplies a
        // complete identity. Never combine a path-only version with another
        // client's default build or browser values.
        let (Some(client_build_number), Some(native_build_number), Some(browser_version)) = (
            fields.client_build_number,
            fields.native_build_number,
            fields.browser_version.clone(),
        ) else {
            return None;
        };
        metadata_version.as_ref()?;
        SimulationClientVersion {
            id: format!("local-{family}-{version}"),
            family: family.clone(),
            label: format!(
                "{} {version}",
                if family == "phoenix" {
                    "Phoenix"
                } else {
                    "Discord Electron"
                }
            ),
            client_version: version.clone(),
            client_build_number,
            native_build_number,
            chrome_version: fields.chrome_version.clone(),
            electron_version: fields.electron_version.clone(),
            browser_version,
        }
    };
    profile.id = local_profile_id(&family, &version, &profile, executable);
    profile.label = format!(
        "{} {version}",
        if family == "phoenix" {
            "Phoenix"
        } else {
            "Discord Electron"
        }
    );
    if let Some(value) = fields.client_build_number {
        profile.client_build_number = value;
    }
    if let Some(value) = fields.native_build_number {
        profile.native_build_number = value;
    }
    if fields.chrome_version.is_some() {
        profile.chrome_version = fields.chrome_version;
    }
    if fields.electron_version.is_some() {
        profile.electron_version = fields.electron_version;
    }
    if let Some(value) = fields.browser_version {
        profile.browser_version = value;
    }
    Some((profile, executable.to_path_buf()))
}

fn local_profile_id(
    family: &str,
    version: &str,
    profile: &SimulationClientVersion,
    executable: &Path,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(executable.to_string_lossy().as_bytes());
    hasher.update([0]);
    hasher.update(profile.client_build_number.to_le_bytes());
    hasher.update(profile.native_build_number.to_le_bytes());
    hasher.update(profile.browser_version.as_bytes());
    if let Some(chrome) = &profile.chrome_version {
        hasher.update(chrome.as_bytes());
    }
    if let Some(electron) = &profile.electron_version {
        hasher.update(electron.as_bytes());
    }
    let digest = format!("{:x}", hasher.finalize());
    format!("local-{family}-{version}-{}", &digest[..12])
}

fn family_and_version(executable: &Path) -> Option<(&'static str, Option<String>)> {
    let executable_name = executable
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if is_phoenix_executable_name(executable_name) {
        for ancestor in executable.ancestors() {
            let Some(name) = ancestor.file_name() else {
                continue;
            };
            let name = name.to_string_lossy().to_ascii_lowercase();
            if name.starts_with("phoenix-") {
                return Some(("phoenix", parse_version_suffix(&name, "phoenix-")));
            }
        }
        return Some(("phoenix", None));
    }
    for ancestor in executable.ancestors() {
        let Some(name) = ancestor.file_name() else {
            continue;
        };
        let name = name.to_string_lossy().to_ascii_lowercase();
        if name.starts_with("phoenix-") {
            return Some(("phoenix", parse_version_suffix(&name, "phoenix-")));
        }
        if name.starts_with("app-") {
            return Some(("electron", parse_version_suffix(&name, "app-")));
        }
    }
    Some(("electron", None))
}

fn is_phoenix_executable_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "discord-phoenix" | "discord-phoenix.exe" | "phoenix" | "phoenix.exe"
    )
}

fn parse_version_suffix(value: &str, prefix: &str) -> Option<String> {
    let version = value.strip_prefix(prefix)?;
    let parts: Vec<_> = version.split('.').collect();
    (parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.parse::<u32>().is_ok()))
    .then(|| version.to_string())
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect::<Vec<_>>();
    let right = right
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect::<Vec<_>>();
    left.cmp(&right)
}

fn merge_local_fields(fields: &mut LocalFields, value: &Value) {
    fields.version = fields
        .version
        .clone()
        .or_else(|| string_field(value, &["version", "client_version", "clientVersion"]))
        .or_else(|| host_version_field(value));
    fields.family = fields.family.clone().or_else(|| {
        string_field(value, &["family", "client_family", "clientFamily"])
            .map(|family| family.to_ascii_lowercase())
            .filter(|family| matches!(family.as_str(), "electron" | "phoenix"))
    });
    fields.client_build_number = fields.client_build_number.or_else(|| {
        number_field(
            value,
            &[
                "client_build_number",
                "clientBuildNumber",
                "build_number",
                "buildNumber",
            ],
        )
    });
    fields.native_build_number = fields
        .native_build_number
        .or_else(|| number_field(value, &["native_build_number", "nativeBuildNumber"]));
    fields.chrome_version = fields
        .chrome_version
        .clone()
        .or_else(|| string_field(value, &["chrome_version", "chromeVersion"]));
    fields.electron_version = fields
        .electron_version
        .clone()
        .or_else(|| string_field(value, &["electron_version", "electronVersion"]));
    fields.browser_version = fields
        .browser_version
        .clone()
        .or_else(|| string_field(value, &["browser_version", "browserVersion"]));
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str).map(str::to_string))
}

fn number_field(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_u64))
}

fn host_version_field(value: &Value) -> Option<String> {
    let components = value.get("host_version")?.as_array()?;
    (components.len() == 3)
        .then(|| {
            components
                .iter()
                .map(Value::as_u64)
                .collect::<Option<Vec<_>>>()
        })
        .flatten()
        .map(|parts| format!("{}.{}.{}", parts[0], parts[1], parts[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_current_electron_and_phoenix_profiles() {
        assert!(all_versions().iter().any(|version| {
            version.family == "electron" && version.client_version == "1.0.9274"
        }));
        assert!(all_versions().iter().any(|version| {
            version.family == "phoenix" && version.client_version == "2.0.101652"
        }));
        assert!(all_versions().iter().any(|version| {
            version.family == "phoenix" && version.client_version == "2.0.102170"
        }));
        assert_eq!(all_versions().len(), 3);
    }

    #[test]
    fn profile_lookup_rejects_unknown_versions() {
        assert!(find_version("phoenix-missing").is_none());
        assert_eq!(
            find_version("phoenix-2.0.102170")
                .expect("Phoenix profile")
                .native_build_number,
            102170
        );
    }

    #[test]
    fn local_paths_map_to_electron_and_phoenix_profiles() {
        let electron_path = Path::new("fixture")
            .join("app-1.0.9274")
            .join("Discord.exe");
        let electron = family_and_version(&electron_path).expect("Electron path");
        assert_eq!(electron, ("electron", Some("1.0.9274".into())));

        let phoenix_path = Path::new("fixture")
            .join("phoenix-2.0.102170")
            .join("Discord.exe");
        let phoenix = family_and_version(&phoenix_path).expect("Phoenix path");
        assert_eq!(phoenix, ("phoenix", Some("2.0.102170".into())));
    }

    #[test]
    fn phoenix_executable_name_has_priority_without_a_version_ancestor() {
        let path = Path::new("fixture").join("bin").join("discord-phoenix");
        assert_eq!(family_and_version(&path), Some(("phoenix", None)));
    }

    #[test]
    fn phoenix_executable_name_keeps_its_version_ancestor() {
        let path = Path::new("fixture")
            .join("phoenix-2.0.102170")
            .join("discord-phoenix");
        assert_eq!(
            family_and_version(&path),
            Some(("phoenix", Some("2.0.102170".into())))
        );
    }

    #[test]
    fn local_profiles_with_distinct_metadata_get_distinct_ids() {
        let first_root = tempfile::tempdir().unwrap();
        let second_root = tempfile::tempdir().unwrap();
        let first = first_root.path().join("Discord");
        let second = second_root.path().join("Discord");
        for (path, build) in [(&first, 100u64), (&second, 200u64)] {
            fs::write(path, []).unwrap();
            fs::write(
                path.parent().unwrap().join("build_info.json"),
                serde_json::json!({
                    "family": "phoenix",
                    "version": "9.9.9",
                    "client_build_number": build,
                    "native_build_number": build,
                    "browser_version": "99.0.0"
                })
                .to_string(),
            )
            .unwrap();
        }

        let first_profile = profile_from_executable(&first).unwrap().0;
        let second_profile = profile_from_executable(&second).unwrap().0;
        assert_ne!(first_profile.id, second_profile.id);
        assert_ne!(
            first_profile.client_build_number,
            second_profile.client_build_number
        );
    }

    #[test]
    fn known_roots_scan_phoenix_only_version_directories() {
        let root = tempfile::tempdir().unwrap();
        let executable = root
            .path()
            .join("phoenix-2.0.102170")
            .join("discord-phoenix");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, []).unwrap();

        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        collect_candidates_from_root(root.path(), 0, &mut candidates, &mut seen);

        assert_eq!(candidates, vec![executable]);
    }

    #[test]
    fn metadata_supplies_version_for_native_paths_without_version_ancestors() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("Discord");
        fs::write(&executable, []).unwrap();
        fs::write(
            root.path().join("build_info.json"),
            serde_json::json!({
                "family": "phoenix",
                "version": "9.9.9",
                "client_build_number": 999999,
                "native_build_number": 999999,
                "browser_version": "99.0.0"
            })
            .to_string(),
        )
        .unwrap();

        let (profile, _) = profile_from_executable(&executable).expect("metadata profile");
        assert_eq!(profile.family, "phoenix");
        assert_eq!(profile.client_version, "9.9.9");
        assert_eq!(profile.client_build_number, 999999);
        assert_eq!(profile.browser_version, "99.0.0");
    }

    #[test]
    fn unknown_versions_require_complete_metadata() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("phoenix-9.9.9").join("discord-phoenix");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, []).unwrap();
        fs::write(
            executable.parent().unwrap().join("build_info.json"),
            serde_json::json!({ "version": "9.9.9" }).to_string(),
        )
        .unwrap();

        assert!(profile_from_executable(&executable).is_none());
    }

    #[test]
    fn metadata_fields_override_catalog_values_without_guessing_missing_fields() {
        let mut fields = LocalFields::default();
        merge_local_fields(
            &mut fields,
            &serde_json::json!({
                "host_version": [2, 0, 102170],
                "native_build_number": 102170,
                "client_build_number": 698224
            }),
        );
        assert_eq!(fields.version.as_deref(), Some("2.0.102170"));
        assert_eq!(fields.native_build_number, Some(102170));
        assert_eq!(fields.client_build_number, Some(698224));
        assert!(fields.chrome_version.is_none());
    }
}
