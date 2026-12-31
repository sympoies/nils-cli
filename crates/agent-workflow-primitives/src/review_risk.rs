//! Pure risk classification for a complete, provider-bound comparison.
use crate::path_classes::{glob_matches, validate_pattern};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

pub const POLICY_PATH: &str = ".forge-review-risk.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskTier {
    None,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedPath {
    pub path: String,
    pub previous_path: Option<String>,
    pub additions: u64,
    pub deletions: u64,
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanonicalChange {
    DevlogFold,
    ReleaseBump,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Classification {
    pub tier: RiskTier,
    pub production_lines: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TierPolicy {
    docs: Vec<String>,
    tests: Vec<String>,
    generated: Vec<String>,
    pub generated_check: Option<String>,
    high: Vec<String>,
    medium: Vec<String>,
    devlog_fold: Vec<String>,
    release_bump: Vec<String>,
}

fn matches_any(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|pattern| glob_matches(pattern, path))
}

pub(crate) struct PathSignals {
    test: bool,
    docs: bool,
    generated: bool,
    medium: bool,
    pub(crate) high: bool,
}

impl PathSignals {
    pub(crate) fn production(&self) -> bool {
        !(self.test || self.docs || self.generated)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReverseRole {
    Production,
    Test,
    Document,
}

impl TierPolicy {
    pub fn parse(source: &str) -> Result<Self, &'static str> {
        let policy: Self = toml::from_str(source).map_err(|_| "invalid review risk policy")?;
        let groups = [
            &policy.docs,
            &policy.tests,
            &policy.generated,
            &policy.high,
            &policy.medium,
            &policy.devlog_fold,
            &policy.release_bump,
        ];
        if policy.generated_check.as_ref().is_some_and(|name| {
            policy.generated.is_empty()
                || name.is_empty()
                || name.trim() != name
                || name.chars().any(char::is_control)
        }) || groups.iter().all(|group| group.is_empty())
            || groups.into_iter().flatten().any(|pattern| {
                pattern.trim() != pattern
                    || pattern.contains(['\\', '\0'])
                    || pattern.split('/').any(|p| matches!(p, "" | "." | ".."))
                    || validate_pattern(pattern).is_err()
            })
        {
            return Err("expected repository-relative review risk globs");
        }
        Ok(policy)
    }

    pub(crate) fn signals(&self, path: &str) -> PathSignals {
        let test = matches_any(&self.tests, path);
        let docs = matches_any(&self.docs, path);
        let generated = matches_any(&self.generated, path);
        let medium = matches_any(&self.medium, path);
        let unlisted = !(test || docs || generated || medium);
        PathSignals {
            test,
            docs,
            generated,
            medium,
            high: unlisted || high_path(path) || matches_any(&self.high, path),
        }
    }

    /// Reverse checks must still cover runnable and configuration inputs
    /// even when excluded from production line accounting.
    pub fn reverse_role(&self, path: &str) -> ReverseRole {
        let signals = self.signals(path);
        // Fold reserved inputs only. Policy globs match the original Git path.
        let folded = path.to_ascii_lowercase();
        let (directories, name) = folded.rsplit_once('/').unwrap_or(("", &folded));
        let extension = name.rsplit_once('.').map(|(_, ext)| ext);
        if signals.production()
            || matches!(
                name,
                "agents.md" | "build.rs" | "makefile" | "dockerfile" | "jenkinsfile"
            )
            || [".github/", "scripts/", ".config/", ".cargo/", "release/"]
                .iter()
                .any(|prefix| folded.starts_with(prefix))
            || matches!(
                extension,
                Some(
                    "toml"
                        | "yaml"
                        | "yml"
                        | "json"
                        | "jsonc"
                        | "ini"
                        | "cfg"
                        | "conf"
                        | "lock"
                        | "xml"
                )
            )
        {
            return ReverseRole::Production;
        }
        if signals.test {
            return ReverseRole::Test;
        }

        let reserved_dir = directories
            .split('/')
            .any(|dir| dir.starts_with('.') || matches!(dir, "scripts" | "release"));
        let instructions = name.strip_suffix(".md").is_some_and(|stem| {
            matches!(stem, "skill" | "copilot-instructions")
                || ["agents", "claude", "gemini"]
                    .iter()
                    .any(|prefix| stem.starts_with(prefix))
        });
        if !reserved_dir
            && !instructions
            && [".md", ".rst", ".adoc"]
                .iter()
                .any(|suffix| path.ends_with(suffix))
        {
            ReverseRole::Document
        } else {
            // Ambiguous generated or documentation paths can be tool inputs.
            ReverseRole::Production
        }
    }

    /// A canonical verdict must cover this entire comparison. Paths alone
    /// never establish a release bump or automated fold.
    pub fn classify(
        &self,
        files: &[ChangedPath],
        verified: Option<CanonicalChange>,
    ) -> Result<Classification, &'static str> {
        if files.is_empty() {
            return Err("empty comparison");
        }
        let exception = verified.map(|proof| match proof {
            CanonicalChange::DevlogFold => &self.devlog_fold,
            CanonicalChange::ReleaseBump => &self.release_bump,
        });
        let mut tier = RiskTier::None;
        let mut production_lines = 0u64;
        let mut canonical = verified.is_some();
        for file in files {
            file.validate()?;
            let mut production = false;
            let structural = file.previous_path.is_some()
                || file
                    .old_mode
                    .iter()
                    .chain(&file.new_mode)
                    .any(|mode| mode != "100644");
            if structural {
                tier = tier.max(RiskTier::Medium);
            }
            for path in file.previous_path.iter().chain([&file.path]) {
                canonical &=
                    !structural && exception.is_some_and(|patterns| matches_any(patterns, path));
                let signals = self.signals(path);
                production |= signals.production();
                let PathSignals {
                    test,
                    docs,
                    generated,
                    medium,
                    high,
                } = signals;
                let class = if high {
                    RiskTier::High
                } else if medium {
                    RiskTier::Medium
                } else if test {
                    if file.deletions == 0 && file.new_mode.is_some() && file.additions > 0 {
                        RiskTier::Low
                    } else {
                        RiskTier::Medium
                    }
                } else if docs {
                    RiskTier::Low
                } else {
                    debug_assert!(generated);
                    RiskTier::None
                };
                tier = tier.max(class);
            }
            if production {
                production_lines = production_lines
                    .checked_add(file.additions)
                    .and_then(|n| n.checked_add(file.deletions))
                    .ok_or("production line count overflow")?;
            }
        }
        if canonical {
            tier = RiskTier::None;
        }
        Ok(Classification {
            tier,
            production_lines,
        })
    }
}

impl ChangedPath {
    fn validate(&self) -> Result<(), &'static str> {
        if self.old_mode.is_none() && self.new_mode.is_none()
            || self
                .old_mode
                .iter()
                .chain(&self.new_mode)
                .any(|mode| !matches!(mode.as_str(), "100644" | "100755" | "120000" | "160000"))
            || self.previous_path.is_some() && (self.old_mode.is_none() || self.new_mode.is_none())
            || self.previous_path.iter().chain([&self.path]).any(|path| {
                path.contains(['\0', '\\']) || path.split('/').any(|p| matches!(p, "" | "." | ".."))
            })
        {
            return Err("invalid review comparison path or mode");
        }
        Ok(())
    }
}

fn high_path(path: &str) -> bool {
    if matches!(
        path,
        POLICY_PATH
            | ".forge-cli.toml"
            | "Cargo.toml"
            | "Cargo.lock"
            | "deny.toml"
            | "VALIDATION.toml"
            | "AGENTS.md"
            | "lefthook.yml"
            | "rust-toolchain.toml"
    ) || path.starts_with(".github/")
        || path.starts_with("scripts/")
        || path.starts_with(".config/")
        || path.starts_with(".cargo/")
        || path.rsplit('/').next() == Some("build.rs")
        || path.starts_with("release/")
    {
        return true;
    }
    let Some((name, file)) = path.strip_prefix("crates/").and_then(|p| p.split_once('/')) else {
        return false;
    };
    let mut words = file.split(['/', '.', '-', '_']);
    if file == "Cargo.toml"
        || words.clone().any(|part| {
            matches!(
                part,
                "credential"
                    | "credentials"
                    | "account"
                    | "accounts"
                    | "auth"
                    | "identity"
                    | "token"
                    | "secrets"
                    | "password"
                    | "keychain"
                    | "oauth"
                    | "login"
                    | "logout"
                    | "release"
            )
        })
    {
        return true;
    }
    match name {
        "forge-cli" => words.any(|part| {
            matches!(
                part,
                "merge"
                    | "hold"
                    | "freeze"
                    | "review"
                    | "reviews"
                    | "settings"
                    | "handoff"
                    | "deliver"
                    | "integrity"
                    | "convergence"
                    | "policy"
                    | "config"
                    | "gate"
                    | "checks"
                    | "evidence"
                    | "permission"
            )
        }),
        "agent-session" => words.any(|part| {
            matches!(
                part,
                "coordination"
                    | "admission"
                    | "send"
                    | "delete"
                    | "deletion"
                    | "teardown"
                    | "record"
                    | "records"
                    | "metadata"
                    | "lifecycle"
                    | "lineage"
                    | "contention"
                    | "mailbox"
                    | "lock"
                    | "lease"
                    | "registry"
                    | "guard"
                    | "storage"
                    | "store"
            )
        }),
        _ => false,
    }
}
