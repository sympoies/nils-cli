use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::fs as shared_fs;

use super::auth;
use super::paths;
use super::profile::ProviderProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampPolicy {
    Strict,
    BestEffort,
}

/// Why a same-identity secret was left untouched to keep its refresh token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncRefusal {
    /// The active file has no real refresh token, the secret has one.
    ActiveLacksRefreshToken,
    /// Both carry a refresh token and the active file's `last_refresh` is older.
    ActiveOlderThanSecret,
}

impl SyncRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::ActiveLacksRefreshToken => "active-missing-refresh-token",
            Self::ActiveOlderThanSecret => "active-older-than-secret",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedSync {
    pub path: PathBuf,
    pub reason: SyncRefusal,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncSecretsResult {
    pub auth_file_present: bool,
    pub auth_identity_present: bool,
    pub synced: usize,
    /// Includes the refused targets.
    pub skipped: usize,
    pub updated_files: Vec<PathBuf>,
    pub refused: Vec<RefusedSync>,
}

impl SyncSecretsResult {
    fn auth_file_missing() -> Self {
        Self {
            auth_file_present: false,
            auth_identity_present: false,
            synced: 0,
            skipped: 0,
            updated_files: Vec::new(),
            refused: Vec::new(),
        }
    }

    fn auth_identity_missing() -> Self {
        Self {
            auth_file_present: true,
            auth_identity_present: false,
            synced: 0,
            skipped: 0,
            updated_files: Vec::new(),
            refused: Vec::new(),
        }
    }
}

#[derive(Debug, Error)]
pub enum SyncSecretsError {
    #[error("failed to hash auth file {path}: {source}")]
    HashAuthFile {
        path: PathBuf,
        #[source]
        source: shared_fs::FileHashError,
    },
    #[error("failed to read auth file {path}: {source}")]
    ReadAuthFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to hash secret file {path}: {source}")]
    HashSecretFile {
        path: PathBuf,
        #[source]
        source: shared_fs::FileHashError,
    },
    #[error("failed to write secret file {path}: {source}")]
    WriteSecretFile {
        path: PathBuf,
        #[source]
        source: shared_fs::AtomicWriteError,
    },
    #[error("failed to write timestamp file {path}: {source}")]
    WriteTimestampFile {
        path: PathBuf,
        #[source]
        source: shared_fs::TimestampError,
    },
}

pub fn sync_auth_to_matching_secrets(
    profile: &ProviderProfile,
    auth_file: &Path,
    secret_file_mode: u32,
    timestamp_policy: TimestampPolicy,
) -> Result<SyncSecretsResult, SyncSecretsError> {
    if !auth_file.is_file() {
        return Ok(SyncSecretsResult::auth_file_missing());
    }

    let auth_key = match auth::identity_key_from_auth_file(auth_file).ok().flatten() {
        Some(value) => value,
        None => return Ok(SyncSecretsResult::auth_identity_missing()),
    };

    let auth_last_refresh = auth::last_refresh_from_auth_file(auth_file).ok().flatten();
    let auth_hash =
        shared_fs::sha256_file(auth_file).map_err(|source| SyncSecretsError::HashAuthFile {
            path: auth_file.to_path_buf(),
            source,
        })?;
    let auth_contents = fs::read(auth_file).map_err(|source| SyncSecretsError::ReadAuthFile {
        path: auth_file.to_path_buf(),
        source,
    })?;

    let auth_has_refresh_token = auth::auth_file_has_real_refresh_token(auth_file);

    let mut result = SyncSecretsResult {
        auth_file_present: true,
        auth_identity_present: true,
        synced: 0,
        skipped: 0,
        updated_files: Vec::new(),
        refused: Vec::new(),
    };

    if let Some(secret_dir) = paths::resolve_secret_dir(profile)
        && let Ok(entries) = fs::read_dir(secret_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json") {
                continue;
            }

            let candidate_key = match auth::identity_key_from_auth_file(&path).ok().flatten() {
                Some(value) => value,
                None => {
                    result.skipped += 1;
                    continue;
                }
            };
            if candidate_key != auth_key {
                result.skipped += 1;
                continue;
            }

            let secret_hash = shared_fs::sha256_file(&path).map_err(|source| {
                SyncSecretsError::HashSecretFile {
                    path: path.clone(),
                    source,
                }
            })?;
            if secret_hash == auth_hash {
                result.skipped += 1;
                continue;
            }

            if let Some(reason) =
                refusal_for_secret(&path, auth_has_refresh_token, auth_last_refresh.as_deref())
            {
                result.skipped += 1;
                result.refused.push(RefusedSync { path, reason });
                continue;
            }

            shared_fs::write_atomic(&path, &auth_contents, secret_file_mode).map_err(|source| {
                SyncSecretsError::WriteSecretFile {
                    path: path.clone(),
                    source,
                }
            })?;
            write_timestamp_for_target(
                profile,
                &path,
                auth_last_refresh.as_deref(),
                timestamp_policy,
            )?;
            result.synced += 1;
            result.updated_files.push(path);
        }
    }

    write_timestamp_for_target(
        profile,
        auth_file,
        auth_last_refresh.as_deref(),
        timestamp_policy,
    )?;

    Ok(result)
}

/// A refresh-capable secret is never replaced by a document that cannot renew
/// itself, nor by an older refresh-capable document. Missing or unparseable
/// `last_refresh` values carry no ordering, so they do not refuse.
fn refusal_for_secret(
    secret: &Path,
    auth_has_refresh_token: bool,
    auth_last_refresh: Option<&str>,
) -> Option<SyncRefusal> {
    if !auth::auth_file_has_real_refresh_token(secret) {
        return None;
    }
    if !auth_has_refresh_token {
        return Some(SyncRefusal::ActiveLacksRefreshToken);
    }
    let secret_last_refresh = auth::last_refresh_from_auth_file(secret).ok().flatten();
    refresh_is_older(auth_last_refresh, secret_last_refresh.as_deref())
        .then_some(SyncRefusal::ActiveOlderThanSecret)
}

/// Only two parseable last_refresh timestamps can prove a candidate is older.
pub fn refresh_is_older(candidate: Option<&str>, existing: Option<&str>) -> bool {
    candidate
        .and_then(parse_refresh_time)
        .zip(existing.and_then(parse_refresh_time))
        .is_some_and(|(candidate, existing)| candidate < existing)
}

fn parse_refresh_time(value: &str) -> Option<jiff::Timestamp> {
    value.trim().parse().ok()
}

fn write_timestamp_for_target(
    profile: &ProviderProfile,
    target_file: &Path,
    iso: Option<&str>,
    timestamp_policy: TimestampPolicy,
) -> Result<(), SyncSecretsError> {
    let Some(timestamp_path) = paths::resolve_secret_timestamp_path(profile, target_file) else {
        return Ok(());
    };
    match shared_fs::write_timestamp(&timestamp_path, iso) {
        Ok(()) => Ok(()),
        Err(source) => match timestamp_policy {
            TimestampPolicy::Strict => Err(SyncSecretsError::WriteTimestampFile {
                path: timestamp_path,
                source,
            }),
            TimestampPolicy::BestEffort => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{SyncRefusal, TimestampPolicy, sync_auth_to_matching_secrets};
    use crate::provider_runtime::{
        ExecInvocation, ExecProfile, HomePathSelection, PathsProfile, ProviderDefaults,
        ProviderEnvKeys, ProviderProfile,
    };
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::sync::atomic::AtomicBool;

    const HEADER: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0";
    const PAYLOAD_ALPHA: &str = "eyJzdWIiOiJ1c2VyXzEyMyIsImVtYWlsIjoiYWxwaGFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF91c2VyX2lkIjoidXNlcl8xMjMiLCJlbWFpbCI6ImFscGhhQGV4YW1wbGUuY29tIn19";
    const PAYLOAD_BETA: &str = "eyJzdWIiOiJ1c2VyXzQ1NiIsImVtYWlsIjoiYmV0YUBleGFtcGxlLmNvbSIsImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6eyJjaGF0Z3B0X3VzZXJfaWQiOiJ1c2VyXzQ1NiIsImVtYWlsIjoiYmV0YUBleGFtcGxlLmNvbSJ9fQ";
    const SECRET_HOME: &[&str] = &[".config", "test-secrets"];
    const AUTH_HOME: &[&str] = &[".config", "test-auth.json"];
    static WARNED_INVALID_ALLOW_DANGEROUS: AtomicBool = AtomicBool::new(false);

    static TEST_PROFILE: ProviderProfile = ProviderProfile {
        provider_name: "test",
        env: ProviderEnvKeys {
            model: "TEST_MODEL",
            reasoning: "TEST_REASONING",
            allow_dangerous_enabled: "TEST_ALLOW_DANGEROUS",
            secret_dir: "TEST_SECRET_DIR",
            auth_file: "TEST_AUTH_FILE",
            secret_cache_dir: "TEST_SECRET_CACHE_DIR",
            prompt_segment_enabled: "TEST_PROMPT_SEGMENT_ENABLED",
            auto_refresh_enabled: "TEST_AUTO_REFRESH_ENABLED",
            auto_refresh_min_days: "TEST_AUTO_REFRESH_MIN_DAYS",
        },
        defaults: ProviderDefaults {
            model: "test-model",
            reasoning: "medium",
            prompt_segment_enabled: "false",
            auto_refresh_enabled: "false",
            auto_refresh_min_days: "5",
        },
        paths: PathsProfile {
            feature_name: "test",
            feature_tool_script: "test-tools.zsh",
            secret_dir_home: HomePathSelection::ModernOnly(SECRET_HOME),
            auth_file_home: HomePathSelection::ModernOnly(AUTH_HOME),
            secret_cache_home: None,
        },
        exec: ExecProfile {
            default_caller_prefix: "test",
            missing_prompt_label: "_test_exec_dangerous",
            binary_name: "test-bin",
            failed_exec_message_prefix: "test-tools: failed to run test exec",
            invocation: ExecInvocation::CodexStyle,
            warned_invalid_allow_dangerous: &WARNED_INVALID_ALLOW_DANGEROUS,
        },
    };

    fn token(payload: &str) -> String {
        format!("{HEADER}.{payload}.sig")
    }

    fn auth_json(
        payload: &str,
        account_id: &str,
        refresh_token: &str,
        last_refresh: &str,
    ) -> String {
        format!(
            r#"{{"tokens":{{"access_token":"{}","id_token":"{}","refresh_token":"{}","account_id":"{}"}},"last_refresh":"{}"}}"#,
            token(payload),
            token(payload),
            refresh_token,
            account_id,
            last_refresh
        )
    }

    #[test]
    fn sync_auth_to_matching_secrets_updates_only_identity_matches() {
        let lock = GlobalStateLock::new();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let secret_dir = dir.path().join("secrets");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&secret_dir).expect("secrets");
        std::fs::create_dir_all(&cache_dir).expect("cache");

        let auth_file = dir.path().join("auth.json");
        let alpha = secret_dir.join("alpha.json");
        let beta = secret_dir.join("beta.json");
        std::fs::write(
            &auth_file,
            auth_json(
                PAYLOAD_ALPHA,
                "acct_001",
                "refresh_new",
                "2025-01-20T12:34:56Z",
            ),
        )
        .expect("auth");
        std::fs::write(
            &alpha,
            auth_json(
                PAYLOAD_ALPHA,
                "acct_001",
                "refresh_old",
                "2025-01-19T12:34:56Z",
            ),
        )
        .expect("alpha");
        std::fs::write(
            &beta,
            auth_json(
                PAYLOAD_BETA,
                "acct_002",
                "refresh_beta",
                "2025-01-18T12:34:56Z",
            ),
        )
        .expect("beta");
        std::fs::write(secret_dir.join("invalid.json"), "{invalid").expect("invalid");

        let _secret = EnvGuard::set(
            &lock,
            "TEST_SECRET_DIR",
            secret_dir.to_string_lossy().as_ref(),
        );
        let _cache = EnvGuard::set(
            &lock,
            "TEST_SECRET_CACHE_DIR",
            cache_dir.to_string_lossy().as_ref(),
        );

        let result = sync_auth_to_matching_secrets(
            &TEST_PROFILE,
            &auth_file,
            crate::fs::SECRET_FILE_MODE,
            TimestampPolicy::Strict,
        )
        .expect("sync");

        assert!(result.auth_file_present);
        assert!(result.auth_identity_present);
        assert_eq!(result.synced, 1);
        assert_eq!(result.skipped, 2);
        assert_eq!(result.updated_files, vec![alpha.clone()]);
        assert_eq!(
            std::fs::read(&alpha).expect("alpha"),
            std::fs::read(&auth_file).expect("auth")
        );
        assert_ne!(
            std::fs::read(&beta).expect("beta"),
            std::fs::read(&auth_file).expect("auth")
        );
        assert_eq!(
            std::fs::read_to_string(cache_dir.join("alpha.json.timestamp"))
                .expect("alpha timestamp"),
            "2025-01-20T12:34:56Z"
        );
        assert_eq!(
            std::fs::read_to_string(cache_dir.join("auth.json.timestamp")).expect("auth timestamp"),
            "2025-01-20T12:34:56Z"
        );
    }

    /// Mirrors an active document over a secret of the same identity and
    /// returns the secret bytes before and after, with the sync result.
    fn sync_active_over_secret(
        active: String,
        secret: String,
    ) -> (Vec<u8>, Vec<u8>, super::SyncSecretsResult) {
        let lock = GlobalStateLock::new();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let secret_dir = dir.path().join("secrets");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&secret_dir).expect("secrets");
        std::fs::create_dir_all(&cache_dir).expect("cache");

        let auth_file = dir.path().join("auth.json");
        let alpha = secret_dir.join("alpha.json");
        std::fs::write(&auth_file, active).expect("auth");
        std::fs::write(&alpha, secret).expect("alpha");
        let before = std::fs::read(&alpha).expect("alpha before");

        let _secret = EnvGuard::set(
            &lock,
            "TEST_SECRET_DIR",
            secret_dir.to_string_lossy().as_ref(),
        );
        let _cache = EnvGuard::set(
            &lock,
            "TEST_SECRET_CACHE_DIR",
            cache_dir.to_string_lossy().as_ref(),
        );
        let result = sync_auth_to_matching_secrets(
            &TEST_PROFILE,
            &auth_file,
            crate::fs::SECRET_FILE_MODE,
            TimestampPolicy::Strict,
        )
        .expect("sync");
        (before, std::fs::read(&alpha).expect("alpha after"), result)
    }

    /// Mirrors an active document over a refresh-capable secret and asserts
    /// the secret is untouched and reported as refused for `reason`.
    fn assert_refused(active: String, secret: String, reason: SyncRefusal) {
        let (before, after, result) = sync_active_over_secret(active, secret);
        assert_eq!(after, before);
        assert_eq!(result.synced, 0);
        assert_eq!(result.skipped, 1);
        assert!(result.updated_files.is_empty());
        assert_eq!(result.refused.len(), 1);
        assert_eq!(result.refused[0].reason, reason);
    }

    fn refresh_capable_secret() -> String {
        auth_json(
            PAYLOAD_ALPHA,
            "acct_001",
            "refresh_keep",
            "2025-01-19T12:34:56Z",
        )
    }

    #[test]
    fn sync_never_replaces_a_refresh_capable_secret_with_an_access_only_placeholder() {
        assert_refused(
            auth_json(
                PAYLOAD_ALPHA,
                "acct_001",
                "codex-remote-access-only-placeholder",
                "2025-01-20T12:34:56Z",
            ),
            refresh_capable_secret(),
            SyncRefusal::ActiveLacksRefreshToken,
        );
    }

    #[test]
    fn sync_never_replaces_a_refresh_capable_secret_with_an_empty_refresh_token() {
        assert_refused(
            auth_json(PAYLOAD_ALPHA, "acct_001", "", "2025-01-20T12:34:56Z"),
            refresh_capable_secret(),
            SyncRefusal::ActiveLacksRefreshToken,
        );
    }

    #[test]
    fn sync_never_replaces_a_refresh_capable_secret_with_a_missing_refresh_token() {
        let active = format!(
            r#"{{"tokens":{{"access_token":"{}","id_token":"{}","account_id":"acct_001"}},"last_refresh":"2025-01-20T12:34:56Z"}}"#,
            token(PAYLOAD_ALPHA),
            token(PAYLOAD_ALPHA),
        );
        assert_refused(
            active,
            refresh_capable_secret(),
            SyncRefusal::ActiveLacksRefreshToken,
        );
    }

    #[test]
    fn sync_never_replaces_a_refresh_capable_secret_with_an_older_refresh_capable_document() {
        assert_refused(
            auth_json(
                PAYLOAD_ALPHA,
                "acct_001",
                "refresh_stale",
                "2025-01-18T12:34:56Z",
            ),
            refresh_capable_secret(),
            SyncRefusal::ActiveOlderThanSecret,
        );
    }

    #[test]
    fn sync_replaces_a_refresh_capable_secret_when_last_refresh_gives_no_ordering() {
        let active = format!(
            r#"{{"tokens":{{"access_token":"{}","id_token":"{}","refresh_token":"refresh_new","account_id":"acct_001"}}}}"#,
            token(PAYLOAD_ALPHA),
            token(PAYLOAD_ALPHA),
        );
        let (_, after, result) = sync_active_over_secret(active.clone(), refresh_capable_secret());
        assert_eq!(after, active.into_bytes());
        assert_eq!(result.synced, 1);
        assert!(result.refused.is_empty());
    }

    /// `(active last_refresh, secret last_refresh)` pairs that must still
    /// replace a refresh-capable secret because they give no usable ordering
    /// against it, or because the active file is not older.
    #[test]
    fn sync_replaces_a_refresh_capable_secret_unless_the_active_file_is_provably_older() {
        let doc = |refresh_token: &str, last_refresh: Option<&str>| match last_refresh {
            Some(value) => auth_json(PAYLOAD_ALPHA, "acct_001", refresh_token, value),
            None => format!(
                r#"{{"tokens":{{"access_token":"{}","id_token":"{}","refresh_token":"{refresh_token}","account_id":"acct_001"}}}}"#,
                token(PAYLOAD_ALPHA),
                token(PAYLOAD_ALPHA),
            ),
        };
        for (case, (active, secret, replaced)) in [
            (
                Some("2025-01-19T12:34:56Z"),
                Some("2025-01-19T12:34:56Z"),
                true,
            ),
            (Some("2025-01-19T12:34:56Z"), None, true),
            (Some("2025-01-19T12:34:56Z"), Some("not a time"), true),
            (Some("not a time"), Some("2025-01-19T12:34:56Z"), true),
            (
                Some("2025-01-19T12:34:56.5Z"),
                Some("2025-01-19T12:34:56Z"),
                true,
            ),
            (
                Some("2025-01-19T12:34:56Z"),
                Some("2025-01-19T12:34:56.5Z"),
                false,
            ),
            (
                Some("2025-01-19T13:00:00+02:00"),
                Some("2025-01-19T12:00:00Z"),
                false,
            ),
            (
                Some("2025-01-19T13:00:00Z"),
                Some("2025-01-19T14:00:00+02:00"),
                true,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let active_doc = doc("refresh_new", active);
            let (before, after, result) =
                sync_active_over_secret(active_doc.clone(), doc("refresh_old", secret));
            let context = format!("ordering case {case}");
            if replaced {
                assert_eq!(after, active_doc.into_bytes(), "{context}");
                assert_eq!(result.synced, 1, "{context}");
            } else {
                assert_eq!(after, before, "{context}");
                assert_eq!(result.refused.len(), 1, "{context}");
            }
        }
    }

    #[test]
    fn sync_replaces_an_access_only_secret_with_a_refresh_capable_document() {
        let active = auth_json(
            PAYLOAD_ALPHA,
            "acct_001",
            "refresh_new",
            "2025-01-20T12:34:56Z",
        );
        let access_only = auth_json(
            PAYLOAD_ALPHA,
            "acct_001",
            "codex-remote-access-only-placeholder",
            "2025-01-21T12:34:56Z",
        );
        let (_, after, result) = sync_active_over_secret(active.clone(), access_only);
        assert_eq!(after, active.into_bytes());
        assert_eq!(result.synced, 1);
        assert!(result.refused.is_empty());
    }

    #[test]
    fn sync_auth_to_matching_secrets_reports_missing_identity() {
        let lock = GlobalStateLock::new();
        let dir = tempfile::TempDir::new().expect("tempdir");
        let secret_dir = dir.path().join("secrets");
        std::fs::create_dir_all(&secret_dir).expect("secrets");

        let auth_file = dir.path().join("auth.json");
        std::fs::write(&auth_file, r#"{"tokens":{"refresh_token":"only"}}"#).expect("auth");

        let _secret = EnvGuard::set(
            &lock,
            "TEST_SECRET_DIR",
            secret_dir.to_string_lossy().as_ref(),
        );
        let result = sync_auth_to_matching_secrets(
            &TEST_PROFILE,
            &auth_file,
            crate::fs::SECRET_FILE_MODE,
            TimestampPolicy::BestEffort,
        )
        .expect("sync");
        assert!(result.auth_file_present);
        assert!(!result.auth_identity_present);
        assert_eq!(result.synced, 0);
        assert_eq!(result.skipped, 0);
    }
}
