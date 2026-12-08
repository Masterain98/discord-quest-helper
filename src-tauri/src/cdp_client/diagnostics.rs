use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecognizedClient {
    Discord,
    Vesktop,
}

impl RecognizedClient {
    fn label(self) -> &'static str {
        match self {
            Self::Discord => "Discord",
            Self::Vesktop => "Vesktop",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ReportedVersion(u16, u16, u16);

impl ReportedVersion {
    fn parse(value: &str) -> Option<Self> {
        fn component(value: &str) -> Option<u16> {
            // Only a bounded decimal component, not an arbitrary metadata string.
            if value.is_empty() || value.len() > 3 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            value.parse().ok()
        }

        let mut parts = value.split('.');
        let version = Self(
            component(parts.next()?)?,
            component(parts.next()?)?,
            component(parts.next()?)?,
        );
        if parts.next().is_some() {
            return None;
        }
        Some(version)
    }
}

impl fmt::Display for ReportedVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(major, minor, patch) = self;
        write!(f, "{major}.{minor}.{patch}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreflightFailure {
    OwnerInspectionFailed,
    MetadataProbeSetupFailed,
    MetadataUnavailable,
    MetadataReadFailed,
    MetadataTooLarge,
    MetadataInvalid,
    UnsupportedEquibop(Option<ReportedVersion>),
    UnrecognizedRuntime,
    UnverifiedOwner(RecognizedClient),
    MissingEndpointIdentity(RecognizedClient),
}

impl fmt::Display for PreflightFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let check_selection = "Check the selected desktop client before retrying.";
        let (code, stage, message, next_step) = match self {
            Self::OwnerInspectionFailed => (
                "CDP_OWNER_INSPECTION_FAILED",
                "client_identification",
                "Could not inspect the desktop client.",
                check_selection,
            ),
            Self::MetadataProbeSetupFailed => (
                "CDP_METADATA_PROBE_SETUP_FAILED",
                "client_metadata",
                "Could not prepare the local client check.",
                "Retry the check. If it persists, include this code in a report.",
            ),
            Self::MetadataUnavailable => (
                "CDP_METADATA_UNAVAILABLE",
                "client_metadata",
                "The desktop client did not return its status.",
                check_selection,
            ),
            Self::MetadataReadFailed => (
                "CDP_METADATA_READ_FAILED",
                "client_metadata",
                "The desktop client status could not be read.",
                check_selection,
            ),
            Self::MetadataTooLarge => (
                "CDP_METADATA_TOO_LARGE",
                "client_metadata",
                "The desktop client status exceeds the size limit.",
                check_selection,
            ),
            Self::MetadataInvalid => (
                "CDP_METADATA_INVALID",
                "client_metadata",
                "The desktop client returned an invalid status response.",
                check_selection,
            ),
            Self::UnsupportedEquibop(_) => (
                "CDP_EQUIBOP_UNSUPPORTED",
                "client_compatibility",
                "Equibop is not currently supported for CDP quest automation.",
                "This mode is unavailable for Equibop. Include the client version if reporting a compatibility issue.",
            ),
            Self::UnrecognizedRuntime => (
                "CDP_RUNTIME_UNRECOGNIZED",
                "client_compatibility",
                "Unsupported CDP client: the desktop client could not be identified.",
                check_selection,
            ),
            Self::UnverifiedOwner(_) => (
                "CDP_OWNER_UNVERIFIED",
                "client_identification",
                "Unsupported CDP client: the responding desktop client could not be verified.",
                check_selection,
            ),
            Self::MissingEndpointIdentity(_) => (
                "CDP_IDENTITY_MISSING",
                "endpoint_identity",
                "The desktop client did not provide a usable identity.",
                check_selection,
            ),
        };
        let client = match self {
            Self::UnsupportedEquibop(_) => "Equibop",
            Self::UnverifiedOwner(client) | Self::MissingEndpointIdentity(client) => client.label(),
            _ => "Unknown",
        };

        write!(
            f,
            "{message} [code={code}; stage={stage}; reported_client={client}"
        )?;
        if let Self::UnsupportedEquibop(Some(version)) = self {
            write!(f, "; reported_version={version}")?;
        }
        write!(f, "]. No quest code was injected. {next_step}")
    }
}

fn products(agent: &str) -> impl Iterator<Item = (&str, &str)> {
    agent
        .split_ascii_whitespace()
        .filter_map(|token| token.split_once('/'))
}

// Preserve the existing fail-closed preflight decisions. In particular, a
// reported Equibop version is a diagnostic detail, never an authorization signal.
pub(super) fn classify_automation_runtime(
    agent: &str,
    owner_conflicts: bool,
) -> Result<RecognizedClient, PreflightFailure> {
    let mut equibop = products(agent).filter(|(name, _)| name.eq_ignore_ascii_case("equibop"));
    if let Some((_, value)) = equibop.next() {
        let version = if equibop.next().is_none() {
            ReportedVersion::parse(value)
        } else {
            None
        };
        return Err(PreflightFailure::UnsupportedEquibop(version));
    }

    let client = products(agent)
        .find_map(|(name, _)| {
            if name.eq_ignore_ascii_case("discord") {
                Some(RecognizedClient::Discord)
            } else if name.eq_ignore_ascii_case("vesktop") {
                Some(RecognizedClient::Vesktop)
            } else {
                None
            }
        })
        .ok_or(PreflightFailure::UnrecognizedRuntime)?;
    if owner_conflicts {
        return Err(PreflightFailure::UnverifiedOwner(client));
    }
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_equibop_as_unsupported_without_considering_version_or_owner() {
        for (fixture, version) in [
            ("Equibop/3.3.2", Some(ReportedVersion(3, 3, 2))),
            ("eQUiBoP/3.3.6", Some(ReportedVersion(3, 3, 6))),
            ("Equibop/999.999.999", Some(ReportedVersion(999, 999, 999))),
            ("Equibop/3.3.6-nightly", None),
            ("Equibop/", None),
            (
                "Discord/1.0 Vesktop/1.0 Equibop/3.3.6",
                Some(ReportedVersion(3, 3, 6)),
            ),
            ("Equibop/3.3.3 Equibop/3.3.6", None),
        ] {
            for owner_conflicts in [false, true] {
                assert_eq!(
                    classify_automation_runtime(fixture, owner_conflicts),
                    Err(PreflightFailure::UnsupportedEquibop(version)),
                );
            }
        }
    }

    #[test]
    fn retains_previous_allow_and_deny_decisions() {
        let allowed_before = |agent: &str, owner_conflicts: bool| {
            let names: Vec<_> = agent
                .split_ascii_whitespace()
                .filter_map(|token| token.split_once('/'))
                .map(|(name, _)| name.to_ascii_lowercase())
                .collect();
            !owner_conflicts
                && !names.iter().any(|name| name == "equibop")
                && names
                    .iter()
                    .any(|name| name == "discord" || name == "vesktop")
        };

        for fixture in [
            "",
            "Unknown/2.0",
            "Firefox/1.0",
            "Discord",
            "dISCORD/0.0.1",
            "VEskToP/1.6.0",
            "Vesktop/ Discord/3",
            "Equibop/3.3.6",
            "Vesktop/3 Equibop/4",
            "discordian/1",
            "Discord/4 \t EqUIbop/x",
            "Outer/1 d\u{0130}scord/2",
        ] {
            for owner_conflicts in [false, true] {
                assert_eq!(
                    classify_automation_runtime(fixture, owner_conflicts).is_ok(),
                    allowed_before(fixture, owner_conflicts),
                    "{fixture}; owner_conflicts={owner_conflicts}",
                );
            }
        }
        assert_eq!(
            classify_automation_runtime("Discord/0.0.100", false),
            Ok(RecognizedClient::Discord)
        );
        assert_eq!(
            classify_automation_runtime("Vesktop/1.6.0", false),
            Ok(RecognizedClient::Vesktop)
        );
        assert_eq!(
            classify_automation_runtime("Discord/0.0.100", true),
            Err(PreflightFailure::UnverifiedOwner(RecognizedClient::Discord))
        );
        assert_eq!(
            classify_automation_runtime("Firefox/1.0", false),
            Err(PreflightFailure::UnrecognizedRuntime)
        );
    }

    #[test]
    fn diagnostic_only_includes_fixed_fields_and_bounded_reported_version() {
        let reported = classify_automation_runtime("Equibop/3.3.6 Other/untrusted", false)
            .unwrap_err()
            .to_string();
        for expected in [
            "code=CDP_EQUIBOP_UNSUPPORTED",
            "stage=client_compatibility",
            "reported_client=Equibop",
            "reported_version=3.3.6",
            "No quest code was injected.",
        ] {
            assert!(reported.contains(expected), "{reported}");
        }
        assert!(!reported.contains("untrusted"));

        for fixture in [
            "Equibop/3.3.6.123",
            "Equibop/3.3.6/PRIVATE-MARKER",
            "Equibop/3.3.6-PRIVATE-MARKER",
            "Equibop/https://invalid.example/PRIVATE-MARKER",
            "Equibop/user@example.invalid eqUibop/3.3.6",
            "Equibop/3.4444.6",
            "Equibop/3.3.\u{FF16}",
            "Equibop/+3.3.6",
        ] {
            let rendered = classify_automation_runtime(fixture, false)
                .unwrap_err()
                .to_string();
            assert_eq!(
                rendered,
                PreflightFailure::UnsupportedEquibop(None).to_string()
            );
        }
        let unknown = classify_automation_runtime("user@example.invalid/x", false)
            .unwrap_err()
            .to_string();
        assert!(unknown.contains("code=CDP_RUNTIME_UNRECOGNIZED"));
        assert!(!unknown.contains("example.invalid"));
    }

    #[test]
    fn metadata_failures_have_distinct_codes_and_no_endpoint_details() {
        for (failure, expected_code) in [
            (
                PreflightFailure::OwnerInspectionFailed,
                "CDP_OWNER_INSPECTION_FAILED",
            ),
            (
                PreflightFailure::MetadataProbeSetupFailed,
                "CDP_METADATA_PROBE_SETUP_FAILED",
            ),
            (
                PreflightFailure::MetadataUnavailable,
                "CDP_METADATA_UNAVAILABLE",
            ),
            (
                PreflightFailure::MetadataReadFailed,
                "CDP_METADATA_READ_FAILED",
            ),
            (PreflightFailure::MetadataTooLarge, "CDP_METADATA_TOO_LARGE"),
            (PreflightFailure::MetadataInvalid, "CDP_METADATA_INVALID"),
            (
                PreflightFailure::UnverifiedOwner(RecognizedClient::Discord),
                "CDP_OWNER_UNVERIFIED",
            ),
            (
                PreflightFailure::MissingEndpointIdentity(RecognizedClient::Vesktop),
                "CDP_IDENTITY_MISSING",
            ),
        ] {
            let rendered = failure.to_string();
            assert!(rendered.contains(&format!("code={expected_code};")));
            assert!(rendered.contains("; stage="));
            assert!(!rendered.contains("://"));
            assert!(!rendered.contains("reported_version="));
        }
    }
}
