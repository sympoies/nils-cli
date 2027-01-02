use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::error::CliError;
use crate::test_mode;

const EMBEDDED_LOCK: &str = include_str!("../peekaboo-lock.json");
const CLI_NOTARIZATION_WAIVER_TAG: &str = "v3.9.3";
const CLI_NOTARIZATION_WAIVER_COMMIT: &str = "3cfd612adbcb1b43e8431a7a1f3b02ec45d01269";
const CLI_NOTARIZATION_WAIVER_ARCHIVE_SHA256: &str =
    "793251fd3fd3b3f1ba5e61095c1204aa1cfcd6eae19a4d46fdb443b547a8cccf";
const CLI_NOTARIZATION_WAIVER_EXECUTABLE_SHA256: &str =
    "6380687e62cf42d1b7830394cd1e760dffab0db24b270627c15eee7b51c67072";
const CLI_NOTARIZATION_WAIVER_SIGNING_AUTHORITY: &str =
    "Developer ID Application: Peter Steinberger (Y5PE65HELJ)";
const CLI_NOTARIZATION_WAIVER_TEAM_ID: &str = "Y5PE65HELJ";
const CLI_NOTARIZATION_WAIVER_APPROVAL: &str =
    "https://github.com/graysurf/agent-runtime-kit/issues/610#issuecomment-4984437753";
const CLI_NOTARIZATION_WAIVER_APPROVED_AT: &str = "2026-07-15";
const CLI_NOTARIZATION_WAIVER_REASON: &str = "Exact standalone CLI notarization exception retained only to authenticate an in-place upgrade to v4.4.0.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeekabooLock {
    pub schema_version: u8,
    pub repository: String,
    pub tag: String,
    pub commit: String,
    pub released_at: String,
    pub license: LicenseLock,
    pub minimum_macos: String,
    pub assets: Vec<AssetLock>,
    pub archive_policy: ArchivePolicy,
    pub required_capability_probes: Vec<CapabilityProbe>,
    #[serde(default)]
    pub rollback_releases: Vec<RollbackReleaseLock>,
    #[serde(default)]
    pub upgrade_from_releases: Vec<RollbackReleaseLock>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RollbackReleaseLock {
    pub tag: String,
    pub commit: String,
    pub minimum_macos: String,
    pub assets: Vec<AssetLock>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LicenseLock {
    pub spdx: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssetLock {
    pub kind: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub archive_root: String,
    pub executable: String,
    pub executable_sha256: String,
    pub bridge_build: String,
    pub architectures: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub signing_authority: String,
    pub team_id: String,
    pub notarization: NotarizationLock,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_libraries: Vec<RuntimeLibraryLock>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLibraryLock {
    pub name: String,
    pub sha256: String,
    pub architectures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotarizationLock {
    pub policy: NotarizationPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver: Option<NotarizationWaiver>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotarizationPolicy {
    Required,
    Waived,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NotarizationWaiver {
    pub repository: String,
    pub tag: String,
    pub commit: String,
    pub archive_sha256: String,
    pub executable_sha256: String,
    pub signing_authority: String,
    pub team_id: String,
    pub approved_at: String,
    pub approval: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchivePolicy {
    pub reject_absolute_paths: bool,
    pub reject_parent_traversal: bool,
    pub allow_internal_symlinks: bool,
    pub reject_symlink_escape: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapabilityProbe {
    pub id: String,
    pub argv: Vec<String>,
}

impl PeekabooLock {
    pub fn embedded() -> Result<Self, CliError> {
        let raw = match test_mode::lock_path_override() {
            Some(path) => fs::read_to_string(path).map_err(|error| {
                CliError::backend(format!("test Peekaboo lock is unavailable: {error}"))
                    .with_operation("backend.lock")
            })?,
            None => EMBEDDED_LOCK.to_string(),
        };
        let lock: Self = serde_json::from_str(&raw).map_err(|error| {
            CliError::backend(format!("embedded Peekaboo lock is invalid: {error}"))
                .with_operation("backend.lock")
        })?;
        lock.validate()?;
        Ok(lock)
    }

    pub fn cli_asset(&self) -> &AssetLock {
        self.assets
            .iter()
            .find(|asset| asset.kind == "cli")
            .expect("validated lock has a CLI asset")
    }

    pub fn app_asset(&self) -> &AssetLock {
        self.assets
            .iter()
            .find(|asset| asset.kind == "app")
            .expect("validated lock has an app asset")
    }

    pub fn rollback_release(&self, tag: &str, commit: &str) -> Option<&RollbackReleaseLock> {
        self.rollback_releases
            .iter()
            .find(|release| release.tag == tag && release.commit == commit)
    }

    pub fn upgrade_from_release(&self, tag: &str, commit: &str) -> Option<&RollbackReleaseLock> {
        self.upgrade_from_releases
            .iter()
            .find(|release| release.tag == tag && release.commit == commit)
    }

    pub fn transition_release(&self, tag: &str, commit: &str) -> Option<&RollbackReleaseLock> {
        self.rollback_release(tag, commit)
            .or_else(|| self.upgrade_from_release(tag, commit))
    }

    fn validate(&self) -> Result<(), CliError> {
        if self.schema_version != 2 {
            return Err(lock_error("unsupported lock schema version"));
        }
        if self.repository != "https://github.com/openclaw/Peekaboo" {
            return Err(lock_error("unexpected Peekaboo repository"));
        }
        if !self.tag.starts_with('v') || self.commit.len() != 40 || !is_lower_hex(&self.commit) {
            return Err(lock_error("tag or immutable commit is malformed"));
        }
        if self.minimum_macos != "15.0" {
            return Err(lock_error("the supported macOS floor must be exactly 15.0"));
        }
        if !self.archive_policy.reject_absolute_paths
            || !self.archive_policy.reject_parent_traversal
            || !self.archive_policy.allow_internal_symlinks
            || !self.archive_policy.reject_symlink_escape
        {
            return Err(lock_error(
                "archive policy must retain every reviewed extraction guard",
            ));
        }
        let kinds = self
            .assets
            .iter()
            .map(|asset| asset.kind.as_str())
            .collect::<BTreeSet<_>>();
        if kinds != BTreeSet::from(["app", "cli"]) || self.assets.len() != 2 {
            return Err(lock_error(
                "lock must contain exactly one CLI and one app asset",
            ));
        }
        validate_assets(&self.assets, &self.repository, &self.tag, &self.commit)?;
        if self.required_capability_probes.is_empty()
            || self
                .required_capability_probes
                .iter()
                .any(|probe| probe.id.trim().is_empty() || probe.argv.is_empty())
        {
            return Err(lock_error("required capability probes are incomplete"));
        }
        let probe_ids = self
            .required_capability_probes
            .iter()
            .map(|probe| probe.id.as_str())
            .collect::<BTreeSet<_>>();
        let mandatory = BTreeSet::from([
            "action",
            "bridge",
            "click",
            "mcp_stdio",
            "observation",
            "permissions",
            "press",
            "tools",
            "verification",
            "version",
        ]);
        if probe_ids != mandatory || probe_ids.len() != self.required_capability_probes.len() {
            return Err(lock_error(
                "lock must contain each mandatory capability probe exactly once",
            ));
        }
        let mut rollback_tags = BTreeSet::new();
        for release in &self.rollback_releases {
            if !release.tag.starts_with('v')
                || release.commit.len() != 40
                || !is_lower_hex(&release.commit)
                || release.tag == self.tag
                || release.minimum_macos != "15.0"
                || !rollback_tags.insert(release.tag.as_str())
            {
                return Err(lock_error(
                    "rollback release identity is malformed or duplicated",
                ));
            }
            validate_assets(
                &release.assets,
                &self.repository,
                &release.tag,
                &release.commit,
            )?;
        }
        let mut upgrade_tags = BTreeSet::new();
        for release in &self.upgrade_from_releases {
            if !release.tag.starts_with('v')
                || release.commit.len() != 40
                || !is_lower_hex(&release.commit)
                || release.tag == self.tag
                || release.minimum_macos != "15.0"
                || !upgrade_tags.insert(release.tag.as_str())
                || rollback_tags.contains(release.tag.as_str())
            {
                return Err(lock_error(
                    "upgrade-from release identity is malformed, duplicated, or rollback-authorized",
                ));
            }
            validate_assets(
                &release.assets,
                &self.repository,
                &release.tag,
                &release.commit,
            )?;
        }
        Ok(())
    }
}

impl RollbackReleaseLock {
    pub fn cli_asset(&self) -> &AssetLock {
        self.assets
            .iter()
            .find(|asset| asset.kind == "cli")
            .expect("validated rollback lock has a CLI asset")
    }

    pub fn app_asset(&self) -> &AssetLock {
        self.assets
            .iter()
            .find(|asset| asset.kind == "app")
            .expect("validated rollback lock has an app asset")
    }
}

fn validate_assets(
    assets: &[AssetLock],
    repository: &str,
    tag: &str,
    commit: &str,
) -> Result<(), CliError> {
    let kinds = assets
        .iter()
        .map(|asset| asset.kind.as_str())
        .collect::<BTreeSet<_>>();
    if kinds != BTreeSet::from(["app", "cli"]) || assets.len() != 2 {
        return Err(lock_error(
            "release lock must contain exactly one CLI and one app asset",
        ));
    }
    for asset in assets {
        if !asset
            .url
            .starts_with("https://github.com/openclaw/Peekaboo/releases/download/")
            || asset.sha256.len() != 64
            || !is_lower_hex(&asset.sha256)
            || asset.executable_sha256.len() != 64
            || !is_lower_hex(&asset.executable_sha256)
            || !safe_asset_name(&asset.name)
            || !safe_relative_path(&asset.archive_root)
            || !safe_relative_path(&asset.executable)
            || bridge_build_number(&asset.bridge_build, tag).is_none()
            || asset.architectures.is_empty()
            || asset.signing_authority.trim().is_empty()
            || asset.team_id.trim().is_empty()
        {
            return Err(lock_error(format!("asset `{}` is malformed", asset.kind)));
        }
        let mut library_names = BTreeSet::new();
        for library in &asset.runtime_libraries {
            let architectures = library
                .architectures
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            if asset.kind != "cli"
                || !safe_asset_name(&library.name)
                || !library.name.ends_with(".dylib")
                || library.name == asset.executable
                || !library_names.insert(&library.name)
                || library.sha256.len() != 64
                || !is_lower_hex(&library.sha256)
                || architectures.is_empty()
                || architectures.len() != library.architectures.len()
                || !architectures.is_subset(&BTreeSet::from(["arm64", "arm64e", "x86_64"]))
            {
                return Err(lock_error(
                    "CLI runtime library identity is malformed or duplicated",
                ));
            }
        }
        validate_notarization(asset, repository, tag, commit)?;
    }
    Ok(())
}

fn validate_notarization(
    asset: &AssetLock,
    repository: &str,
    tag: &str,
    commit: &str,
) -> Result<(), CliError> {
    match (asset.notarization.policy, &asset.notarization.waiver) {
        (NotarizationPolicy::Required, None) => Ok(()),
        (NotarizationPolicy::Required, Some(_)) => Err(lock_error(format!(
            "asset `{}` has a notarization waiver while notarization is required",
            asset.kind
        ))),
        (NotarizationPolicy::Waived, Some(waiver))
            if asset.kind == "cli"
                && repository == "https://github.com/openclaw/Peekaboo"
                && tag == CLI_NOTARIZATION_WAIVER_TAG
                && commit == CLI_NOTARIZATION_WAIVER_COMMIT
                && asset.sha256 == CLI_NOTARIZATION_WAIVER_ARCHIVE_SHA256
                && asset.executable_sha256 == CLI_NOTARIZATION_WAIVER_EXECUTABLE_SHA256
                && asset.signing_authority == CLI_NOTARIZATION_WAIVER_SIGNING_AUTHORITY
                && asset.team_id == CLI_NOTARIZATION_WAIVER_TEAM_ID
                && waiver.repository == repository
                && waiver.tag == tag
                && waiver.commit == commit
                && waiver.archive_sha256 == asset.sha256
                && waiver.executable_sha256 == asset.executable_sha256
                && waiver.signing_authority == asset.signing_authority
                && waiver.team_id == asset.team_id
                && waiver.approved_at == CLI_NOTARIZATION_WAIVER_APPROVED_AT
                && waiver.approval == CLI_NOTARIZATION_WAIVER_APPROVAL
                && waiver.reason == CLI_NOTARIZATION_WAIVER_REASON =>
        {
            Ok(())
        }
        (NotarizationPolicy::Waived, _) => Err(lock_error(format!(
            "asset `{}` has an invalid notarization waiver",
            asset.kind
        ))),
    }
}

pub(crate) fn bridge_build_number<'a>(value: &'a str, tag: &str) -> Option<&'a str> {
    let version = tag.strip_prefix('v')?;
    let prefix = format!("{version} (");
    let build = value.strip_prefix(&prefix)?.strip_suffix(')')?;
    (!build.is_empty()
        && build.len() <= 64
        && build
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_' | b'+')))
    .then_some(build)
}

fn safe_asset_name(value: &str) -> bool {
    safe_relative_path(value) && !value.contains('/')
}

fn safe_relative_path(value: &str) -> bool {
    if value.is_empty()
        || Path::new(value).is_absolute()
        || value
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return false;
    }
    let mut components = Path::new(value).components().peekable();
    components.peek().is_some()
        && components.all(|component| matches!(component, Component::Normal(_)))
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn lock_error(message: impl Into<String>) -> CliError {
    CliError::backend(message).with_operation("backend.lock")
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{CLI_NOTARIZATION_WAIVER_REASON, NotarizationPolicy, PeekabooLock};

    #[test]
    fn embedded_lock_is_complete_and_immutable() {
        let lock = PeekabooLock::embedded().expect("embedded lock");
        assert_eq!(lock.tag, "v4.11.1");
        assert_eq!(lock.assets.len(), 2);
        assert_eq!(lock.cli_asset().architectures, ["arm64", "x86_64"]);
        assert_eq!(lock.cli_asset().bridge_build, "4.11.1 (4.11.1)");
        assert_eq!(
            lock.cli_asset().notarization.policy,
            NotarizationPolicy::Required
        );
        assert_eq!(
            lock.app_asset().notarization.policy,
            NotarizationPolicy::Required
        );
        assert_eq!(lock.app_asset().bridge_build, "4.11.1 (4110199)");
        assert_eq!(
            lock.app_asset().bundle_id.as_deref(),
            Some("boo.peekaboo.mac")
        );
        assert_eq!(lock.rollback_releases.len(), 3);
        let predecessor = lock
            .rollback_release("v4.9.6", "e08807d08c956471012b595a4d2bddb4dc8031ea")
            .expect("previous backend remains available for rollback");
        assert_eq!(
            predecessor.cli_asset().sha256,
            "01bdd139b7b010630378bbf0e31f54f38fde4501a5805b2bf66b64521b7ceca2"
        );
        assert_eq!(
            predecessor.app_asset().sha256,
            "eab12d6ffa348de3b74e4f69ea420a63611ceab198a4aea81e1c166e7089eaed"
        );
        let accepted = lock
            .rollback_release("v4.4.0", "d82dbd88832688252cbed2254af6433ed9699abd")
            .expect("accepted backend remains available for rollback");
        assert_eq!(
            accepted.cli_asset().sha256,
            "6260d3560dc05b8df6621ffac5544ff987291105842ffeb652ecf018ec725d45"
        );
        assert_eq!(
            accepted.app_asset().sha256,
            "ca87deb3fd705b71e29d51c131ba53d34a3d88f6d1048878a7673e0a049b6764"
        );
        assert_eq!(
            accepted.cli_asset().notarization.policy,
            NotarizationPolicy::Required
        );
        assert_eq!(
            accepted.app_asset().notarization.policy,
            NotarizationPolicy::Required
        );
        assert!(
            lock.upgrade_from_release("v4.2.2", "05675b0b5e2c382146963e19493787d9dac0d45b")
                .is_some()
        );
        assert!(
            lock.upgrade_from_release("v3.9.3", "3cfd612adbcb1b43e8431a7a1f3b02ec45d01269")
                .is_some()
        );
    }

    #[test]
    fn auxiliary_runtime_libraries_are_exact_cli_only_identities() {
        for name in ["../lib.dylib", "/lib.dylib", "nested/lib.dylib", "peekaboo"] {
            let mut lock = PeekabooLock::embedded().expect("lock");
            lock.assets[0].runtime_libraries[0].name = name.into();
            assert!(
                lock.validate().is_err(),
                "unsafe library name accepted: {name}"
            );
        }
        let mut lock = PeekabooLock::embedded().expect("lock");
        lock.assets[0].runtime_libraries[0].sha256 = "a".repeat(63);
        assert!(lock.validate().is_err());
        let mut lock = PeekabooLock::embedded().expect("lock");
        let duplicate = lock.assets[0].runtime_libraries[0].clone();
        lock.assets[0].runtime_libraries.push(duplicate);
        assert!(lock.validate().is_err());
        for architectures in [vec![], vec!["arm64", "arm64"], vec!["unreviewed"]] {
            let mut lock = PeekabooLock::embedded().expect("lock");
            lock.assets[0].runtime_libraries[0].architectures =
                architectures.into_iter().map(String::from).collect();
            assert!(lock.validate().is_err());
        }
        let mut lock = PeekabooLock::embedded().expect("lock");
        lock.assets[1].runtime_libraries = lock.assets[0].runtime_libraries.clone();
        assert!(
            lock.validate().is_err(),
            "CLI sidecars must not be applied to an app bundle"
        );
    }

    #[test]
    fn transition_only_cli_notarization_waiver_is_fail_closed() {
        let lock = PeekabooLock::embedded().expect("embedded lock");
        assert_eq!(
            lock.upgrade_from_releases[0].assets[0]
                .notarization
                .waiver
                .as_ref()
                .expect("CLI waiver")
                .reason,
            CLI_NOTARIZATION_WAIVER_REASON
        );

        let mut mismatched = PeekabooLock::embedded().expect("embedded lock");
        mismatched.upgrade_from_releases[0].assets[0]
            .notarization
            .waiver
            .as_mut()
            .expect("CLI waiver")
            .executable_sha256 = "0".repeat(64);
        assert!(mismatched.validate().is_err());

        let mut app_waiver = PeekabooLock::embedded().expect("embedded lock");
        let cli_waiver = app_waiver.upgrade_from_releases[0].assets[0]
            .notarization
            .clone();
        app_waiver.upgrade_from_releases[0].assets[1].notarization = cli_waiver;
        assert!(app_waiver.validate().is_err());
    }

    #[test]
    fn transition_only_cli_notarization_waiver_rejects_coordinated_tuple_drift() {
        let mut archive = PeekabooLock::embedded().expect("embedded lock");
        archive.upgrade_from_releases[0].assets[0].sha256 = "0".repeat(64);
        archive.upgrade_from_releases[0].assets[0]
            .notarization
            .waiver
            .as_mut()
            .expect("CLI waiver")
            .archive_sha256 = "0".repeat(64);
        assert!(archive.validate().is_err());

        let mut executable = PeekabooLock::embedded().expect("embedded lock");
        executable.upgrade_from_releases[0].assets[0].executable_sha256 = "1".repeat(64);
        executable.upgrade_from_releases[0].assets[0]
            .notarization
            .waiver
            .as_mut()
            .expect("CLI waiver")
            .executable_sha256 = "1".repeat(64);
        assert!(executable.validate().is_err());

        let mut authority = PeekabooLock::embedded().expect("embedded lock");
        authority.upgrade_from_releases[0].assets[0].signing_authority = "Different signer".into();
        authority.upgrade_from_releases[0].assets[0]
            .notarization
            .waiver
            .as_mut()
            .expect("CLI waiver")
            .signing_authority = "Different signer".into();
        assert!(authority.validate().is_err());

        let mut team = PeekabooLock::embedded().expect("embedded lock");
        team.upgrade_from_releases[0].assets[0].team_id = "DIFFERENT".into();
        team.upgrade_from_releases[0].assets[0]
            .notarization
            .waiver
            .as_mut()
            .expect("CLI waiver")
            .team_id = "DIFFERENT".into();
        assert!(team.validate().is_err());
    }

    #[test]
    fn locked_asset_paths_are_confined_to_safe_relative_components() {
        for unsafe_name in [
            "",
            ".",
            "../escape",
            "nested/asset",
            "/private/asset",
            "asset/",
            "./asset",
        ] {
            let mut lock = PeekabooLock::embedded().expect("embedded lock");
            lock.assets[0].name = unsafe_name.into();
            assert!(
                lock.validate().is_err(),
                "unsafe asset name was admitted: {unsafe_name:?}"
            );
        }
        for unsafe_path in [
            "",
            ".",
            "../escape",
            "safe/../escape",
            "/private/escape",
            "safe/./binary",
            "safe//binary",
            "safe/",
        ] {
            let mut archive_root = PeekabooLock::embedded().expect("embedded lock");
            archive_root.assets[0].archive_root = unsafe_path.into();
            assert!(
                archive_root.validate().is_err(),
                "unsafe archive root was admitted: {unsafe_path:?}"
            );

            let mut executable = PeekabooLock::embedded().expect("embedded lock");
            executable.assets[0].executable = unsafe_path.into();
            assert!(
                executable.validate().is_err(),
                "unsafe executable path was admitted: {unsafe_path:?}"
            );
        }
    }

    #[test]
    fn bridge_builds_are_exact_tag_scoped_immutable_identities() {
        for unsafe_build in [
            "",
            "4.2.1 (4020199)",
            "4.2.2",
            "4.2.2 ()",
            "4.2.2 (build value)",
            "4.2.2 (4020299) trailing",
        ] {
            let mut lock = PeekabooLock::embedded().expect("embedded lock");
            lock.assets[0].bridge_build = unsafe_build.into();
            assert!(
                lock.validate().is_err(),
                "unsafe bridge build was admitted: {unsafe_build:?}"
            );
        }
    }
}
