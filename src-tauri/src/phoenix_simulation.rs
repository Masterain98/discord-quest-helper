//! Local client metadata probing for Phoenix and legacy Electron simulation.
//!
//! Installation paths come from the existing desktop-client discovery layer.
//! This module only reads version directories and small metadata files below
//! those already-discovered installation roots. It never scans the home
//! directory or modifies an installed client.

use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
pub fn clear_simulation_client_version() {
    crate::SUPER_PROPERTIES_MANAGER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear_simulation_client_info();
}

fn probe_local_clients() -> SimulationClientProbe {
    let (installations, discovery_errors) =
        discord_cdp_launch_core::discover_client_installations();
    let mut candidates = Vec::new();
    let mut seen_paths = HashSet::new();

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
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
                || !(name.starts_with("app-") || name.starts_with("phoenix-"))
            {
                continue;
            }
            for executable_name in [
                "Discord.exe",
                "DiscordPTB.exe",
                "DiscordCanary.exe",
                "Discord",
                "discord",
                "discord-phoenix.exe",
                "discord-phoenix",
            ] {
                let candidate = path.join(executable_name);
                if candidate.is_file() {
                    add_candidate(&candidate, &mut candidates, &mut seen_paths);
                }
            }
        }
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

fn installation_root(executable: &Path) -> Option<&Path> {
    for ancestor in executable.ancestors() {
        let name = ancestor.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name.starts_with("app-") || name.starts_with("phoenix-") {
            return ancestor.parent();
        }
    }
    executable.parent()
}

#[derive(Default)]
struct LocalFields {
    version: Option<String>,
    client_build_number: Option<u64>,
    native_build_number: Option<u64>,
    chrome_version: Option<String>,
    electron_version: Option<String>,
    browser_version: Option<String>,
}

fn profile_from_executable(executable: &Path) -> Option<(SimulationClientVersion, PathBuf)> {
    let (family, path_version) = family_and_version(executable)?;
    let mut fields = LocalFields {
        version: path_version,
        ..Default::default()
    };
    let root =
        installation_root(executable).unwrap_or_else(|| executable.parent().unwrap_or(executable));
    let version_dir = executable.parent().unwrap_or(root);
    for base in [version_dir, root] {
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
    let version = fields.version?;
    let static_profile = all_versions()
        .iter()
        .find(|profile| profile.family == family && profile.client_version == version);
    let mut profile = static_profile.cloned().unwrap_or_else(|| {
        let native = fields
            .native_build_number
            .or_else(|| {
                version
                    .rsplit('.')
                    .next()
                    .and_then(|part| part.parse().ok())
            })
            .unwrap_or(crate::super_properties::DEFAULT_NATIVE_BUILD_NUMBER);
        SimulationClientVersion {
            id: format!("local-{family}-{version}"),
            family: family.to_string(),
            label: format!(
                "{} {version}",
                if family == "phoenix" {
                    "Phoenix"
                } else {
                    "Discord Electron"
                }
            ),
            client_version: version.clone(),
            client_build_number: fields
                .client_build_number
                .unwrap_or(crate::super_properties::DEFAULT_CLIENT_BUILD_NUMBER),
            native_build_number: native,
            chrome_version: (family == "electron")
                .then(|| crate::super_properties::DEFAULT_CHROME_VERSION.to_string()),
            electron_version: (family == "electron")
                .then(|| crate::super_properties::DEFAULT_ELECTRON_VERSION.to_string()),
            browser_version: fields.browser_version.clone().unwrap_or_else(|| {
                if family == "phoenix" {
                    version.clone()
                } else {
                    crate::super_properties::DEFAULT_ELECTRON_VERSION.to_string()
                }
            }),
        }
    });
    profile.id = format!("local-{family}-{version}");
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

fn family_and_version(executable: &Path) -> Option<(&'static str, Option<String>)> {
    let mut family = "electron";
    let mut version = None;
    for ancestor in executable.ancestors() {
        let name = ancestor.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name.starts_with("phoenix-") {
            family = "phoenix";
            version = parse_version_suffix(&name, "phoenix-");
            break;
        }
        if name.starts_with("app-") {
            version = parse_version_suffix(&name, "app-");
            break;
        }
    }
    version.map(|version| (family, Some(version)))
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
