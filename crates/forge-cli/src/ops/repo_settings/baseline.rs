//! Baseline TOML schema and key table for `repo settings`.
//!
//! The baseline has two sections. `[repo]` keys are fields of
//! `PATCH /repos/{owner}/{repo}` and are read straight off the repository
//! object. `[security]` keys map onto the `security_and_analysis` object that
//! `GET /repos/{owner}/{repo}` returns; each of those fields carries a
//! `{"status": "enabled" | "disabled"}` wrapper, so booleans convert to and
//! from that status string. `public_*` security keys only apply when the
//! repository is public; on a private repository they are skipped, never
//! reported as drift.
//!
//! Unknown sections and unknown keys are rejected at parse time. A key the
//! token cannot read is surfaced as *unknown* by the caller, never as drift.

use nils_common::cli_contract::schema_version_for;

use crate::cli::BINARY;
use crate::error::ForgeError;

/// Whether a baseline key holds a boolean or a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Str,
}

/// Where a baseline key's current value lives and how it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    /// A top-level field of the repository object, sent as a typed field on
    /// `PATCH /repos/{owner}/{repo}`.
    Repo,
    /// A field of the `security_and_analysis` object. Reads unwrap the
    /// `{"status": "enabled" | "disabled"}` wrapper; writes nest the key under
    /// `security_and_analysis` on the same PATCH.
    SecurityAnalysis,
    /// The Dependabot vulnerability-alerts toggle. It is not a field of the
    /// repository object: reads go to `GET /repos/{owner}/{repo}/vulnerability-alerts`
    /// (204 enabled, 404 disabled) and writes to `PUT` (enable) / `DELETE`
    /// (disable) on that endpoint, never through the repository PATCH.
    DependabotAlerts,
    /// The Dependabot security-updates toggle: `GET .../automated-security-fixes`
    /// (`{"enabled": bool}`, 404 disabled), written with `PUT` / `DELETE`. It
    /// needs vulnerability alerts enabled first.
    AutomatedSecurityFixes,
    /// CodeQL default setup: `GET .../code-scanning/default-setup` reports
    /// `state` (`configured` / `not-configured`) and `PATCH` on the same path
    /// sets it. Not a field of the repository object.
    CodeScanningDefaultSetup,
}

impl Store {
    /// Whether the key lives behind its own endpoint instead of the repository
    /// object, so reads and writes bypass the repository PATCH.
    pub fn is_endpoint(self) -> bool {
        matches!(
            self,
            Store::DependabotAlerts
                | Store::AutomatedSecurityFixes
                | Store::CodeScanningDefaultSetup
        )
    }
}

/// One baseline key and how it maps onto provider fields.
#[derive(Debug, Clone, Copy)]
pub struct KeyDef {
    /// The TOML key name within its section.
    pub name: &'static str,
    /// Value type the baseline must use.
    pub kind: Kind,
    /// `true` for `public_*` security keys: only applied to public repos.
    pub public_only: bool,
    /// The provider field name: the repository-object field for [`Store::Repo`],
    /// the `security_and_analysis` sub-object field for [`Store::SecurityAnalysis`],
    /// the path below `repos/{owner}/{repo}/` for the endpoint stores.
    pub field: &'static str,
    /// Where the key's value lives and how it is written.
    pub store: Store,
}

/// `[repo]` section keys: direct fields of `PATCH /repos/{owner}/{repo}`.
pub const REPO_KEYS: &[KeyDef] = &[
    KeyDef {
        name: "delete_branch_on_merge",
        kind: Kind::Bool,
        public_only: false,
        field: "delete_branch_on_merge",
        store: Store::Repo,
    },
    KeyDef {
        name: "allow_squash_merge",
        kind: Kind::Bool,
        public_only: false,
        field: "allow_squash_merge",
        store: Store::Repo,
    },
    KeyDef {
        name: "allow_merge_commit",
        kind: Kind::Bool,
        public_only: false,
        field: "allow_merge_commit",
        store: Store::Repo,
    },
    KeyDef {
        name: "allow_rebase_merge",
        kind: Kind::Bool,
        public_only: false,
        field: "allow_rebase_merge",
        store: Store::Repo,
    },
    KeyDef {
        name: "squash_merge_commit_title",
        kind: Kind::Str,
        public_only: false,
        field: "squash_merge_commit_title",
        store: Store::Repo,
    },
    KeyDef {
        name: "squash_merge_commit_message",
        kind: Kind::Str,
        public_only: false,
        field: "squash_merge_commit_message",
        store: Store::Repo,
    },
    KeyDef {
        name: "allow_update_branch",
        kind: Kind::Bool,
        public_only: false,
        field: "allow_update_branch",
        store: Store::Repo,
    },
    KeyDef {
        name: "allow_auto_merge",
        kind: Kind::Bool,
        public_only: false,
        field: "allow_auto_merge",
        store: Store::Repo,
    },
    KeyDef {
        name: "has_wiki",
        kind: Kind::Bool,
        public_only: false,
        field: "has_wiki",
        store: Store::Repo,
    },
    KeyDef {
        name: "has_projects",
        kind: Kind::Bool,
        public_only: false,
        field: "has_projects",
        store: Store::Repo,
    },
    KeyDef {
        name: "has_discussions",
        kind: Kind::Bool,
        public_only: false,
        field: "has_discussions",
        store: Store::Repo,
    },
];

/// `[security]` section keys. `public_*` keys apply only to public repos.
///
/// Mapping notes:
/// - `public_secret_scanning` -> `security_and_analysis.secret_scanning`
/// - `public_push_protection` -> `security_and_analysis.secret_scanning_push_protection`
/// - `vulnerability_alerts`, `automated_security_fixes` and
///   `public_codeql_default_setup` are not writable through the repository
///   PATCH, so each is read from and written to its own endpoint (see [`Store`]).
pub const SECURITY_KEYS: &[KeyDef] = &[
    KeyDef {
        name: "vulnerability_alerts",
        kind: Kind::Bool,
        public_only: false,
        field: "vulnerability-alerts",
        store: Store::DependabotAlerts,
    },
    KeyDef {
        name: "automated_security_fixes",
        kind: Kind::Bool,
        public_only: false,
        field: "automated-security-fixes",
        store: Store::AutomatedSecurityFixes,
    },
    KeyDef {
        name: "public_secret_scanning",
        kind: Kind::Bool,
        public_only: true,
        field: "secret_scanning",
        store: Store::SecurityAnalysis,
    },
    KeyDef {
        name: "public_push_protection",
        kind: Kind::Bool,
        public_only: true,
        field: "secret_scanning_push_protection",
        store: Store::SecurityAnalysis,
    },
    KeyDef {
        name: "public_codeql_default_setup",
        kind: Kind::Bool,
        public_only: true,
        field: "code-scanning/default-setup",
        store: Store::CodeScanningDefaultSetup,
    },
];

/// A parsed baseline value.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Str(String),
}

impl Value {
    /// Render the value for text output.
    pub fn display(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => s.clone(),
        }
    }
}

/// One baseline entry: the key definition and the desired value.
#[derive(Debug, Clone)]
pub struct Entry {
    pub def: &'static KeyDef,
    pub value: Value,
}

/// A parsed baseline file.
#[derive(Debug, Clone)]
pub struct Baseline {
    pub entries: Vec<Entry>,
}

impl Baseline {
    /// The keys that live behind their own endpoint, so callers read those
    /// endpoints only when the baseline references them.
    pub fn endpoint_defs(&self) -> Vec<&'static KeyDef> {
        self.entries
            .iter()
            .map(|entry| entry.def)
            .filter(|def| def.store.is_endpoint())
            .collect()
    }
}

/// Reject an unknown `[section]` or key with a stable error code.
fn unknown(section: &str, key: &str) -> crate::error::ForgeError {
    ForgeError::validation(
        schema_version_for(BINARY, "repo.settings", 1),
        "repo_settings_baseline_unknown_key",
        format!("unknown baseline key '{key}' in [{section}]"),
        None,
    )
}

fn unknown_section(section: &str) -> crate::error::ForgeError {
    ForgeError::validation(
        schema_version_for(BINARY, "repo.settings", 1),
        "repo_settings_baseline_unknown_section",
        format!("unknown baseline section [{section}]; expected [repo] or [security]"),
        None,
    )
}

fn wrong_type(section: &str, key: &str, kind: Kind) -> crate::error::ForgeError {
    let expected = match kind {
        Kind::Bool => "a boolean",
        Kind::Str => "a string",
    };
    ForgeError::validation(
        schema_version_for(BINARY, "repo.settings", 1),
        "repo_settings_baseline_bad_value",
        format!("baseline key '{key}' in [{section}] must be {expected}"),
        None,
    )
}

fn toml_value_to_value(
    section: &str,
    key: &str,
    kind: Kind,
    value: &toml::Value,
) -> Result<Value, crate::error::ForgeError> {
    match kind {
        Kind::Bool => value
            .as_bool()
            .map(Value::Bool)
            .ok_or_else(|| wrong_type(section, key, kind)),
        Kind::Str => value
            .as_str()
            .map(|s| Value::Str(s.to_string()))
            .ok_or_else(|| wrong_type(section, key, kind)),
    }
}

/// Parse and validate a baseline TOML file, rejecting unknown sections and keys.
pub fn parse(path: &str) -> Result<Baseline, crate::error::ForgeError> {
    let content = std::fs::read_to_string(path).map_err(|error| {
        ForgeError::validation(
            schema_version_for(BINARY, "repo.settings", 1),
            "repo_settings_baseline_unreadable",
            format!("cannot read the baseline file '{path}'"),
            Some(error.to_string()),
        )
    })?;
    let document: toml::Value = toml::from_str(&content).map_err(|error| {
        ForgeError::validation(
            schema_version_for(BINARY, "repo.settings", 1),
            "repo_settings_baseline_invalid_toml",
            format!("the baseline file '{path}' is not valid TOML"),
            Some(error.to_string()),
        )
    })?;
    let table = document.as_table().ok_or_else(|| {
        ForgeError::validation(
            schema_version_for(BINARY, "repo.settings", 1),
            "repo_settings_baseline_invalid_toml",
            "the baseline file must be a TOML table",
            None,
        )
    })?;

    let mut entries = Vec::new();
    for (section, keys) in table {
        let defs = match section.as_str() {
            "repo" => REPO_KEYS,
            "security" => SECURITY_KEYS,
            _ => return Err(unknown_section(section)),
        };
        let table = keys.as_table().ok_or_else(|| {
            ForgeError::validation(
                schema_version_for(BINARY, "repo.settings", 1),
                "repo_settings_baseline_bad_value",
                format!("the [{section}] section must be a table"),
                None,
            )
        })?;
        for (key, value) in table {
            let def = defs
                .iter()
                .find(|def| def.name == key)
                .ok_or_else(|| unknown(section, key))?;
            let value = toml_value_to_value(section, key, def.kind, value)?;
            entries.push(Entry { def, value });
        }
    }
    if entries.is_empty() {
        return Err(ForgeError::validation(
            schema_version_for(BINARY, "repo.settings", 1),
            "repo_settings_baseline_empty",
            format!("the baseline file '{path}' names no keys"),
            None,
        ));
    }
    Ok(Baseline { entries })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_toml(body: &str) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("baseline.toml");
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(body.as_bytes()).expect("write");
        (dir, path.to_string_lossy().into_owned())
    }

    #[test]
    fn parses_repo_and_security_sections() {
        let (_dir, path) = write_toml(
            "[repo]\ndelete_branch_on_merge = true\nhas_wiki = false\nsquash_merge_commit_title = \"PR_TITLE\"\n[security]\nautomated_security_fixes = true\n",
        );
        let baseline = parse(&path).expect("parse");
        assert_eq!(baseline.entries.len(), 4);
    }

    #[test]
    fn rejects_unknown_key() {
        let (_dir, path) = write_toml("[repo]\ndefinitely_not_a_key = true\n");
        let error = parse(&path).expect_err("must reject");
        assert_eq!(error.kind(), "repo_settings_baseline_unknown_key");
    }

    #[test]
    fn rejects_unknown_section() {
        let (_dir, path) = write_toml("[nonsense]\nfoo = true\n");
        let error = parse(&path).expect_err("must reject");
        assert_eq!(error.kind(), "repo_settings_baseline_unknown_section");
    }

    #[test]
    fn rejects_wrong_value_type() {
        let (_dir, path) = write_toml("[repo]\nhas_wiki = \"yes\"\n");
        let error = parse(&path).expect_err("must reject");
        assert_eq!(error.kind(), "repo_settings_baseline_bad_value");
    }
}
