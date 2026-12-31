use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use thiserror::Error;

use crate::fs as shared_fs;

use super::auth;
use super::paths;
use super::profile::ProviderProfile;

mod locks;
pub use locks::{CredentialLocks, matching_credentials};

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
    /// Missing or invalid refresh times, or equal times with different tokens.
    RefreshOrderUnknown,
    /// The stored file changed after its identity was checked.
    SecretChanged,
}

impl SyncRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::ActiveLacksRefreshToken => "active-missing-refresh-token",
            Self::ActiveOlderThanSecret => "active-older-than-secret",
            Self::RefreshOrderUnknown => "refresh-order-unknown",
            Self::SecretChanged => "secret-changed",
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
    #[error("active login is outside the credential lock set")]
    Unlocked,
    #[error("failed to acquire credential lock: {0}")]
    Lock(#[source] std::io::Error),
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
    let Some(key) = auth::identity_key_from_auth_file(auth_file).ok().flatten() else {
        return Ok(SyncSecretsResult::auth_identity_missing());
    };
    let matches = matching_credentials(profile, &key);
    let mut files = vec![auth_file];
    files.extend(matches.iter().map(PathBuf::as_path));
    let locks = CredentialLocks::acquire(&files).map_err(SyncSecretsError::Lock)?;
    sync_auth_to_locked_secrets(
        profile,
        auth_file,
        secret_file_mode,
        timestamp_policy,
        &locks,
    )
}

/// Use the caller's existing lock set. A profile discovered after acquisition
/// must never become an unlocked write, even if it now matches the active login.
pub fn sync_auth_to_locked_secrets(
    profile: &ProviderProfile,
    auth_file: &Path,
    secret_file_mode: u32,
    timestamp_policy: TimestampPolicy,
    locks: &CredentialLocks,
) -> Result<SyncSecretsResult, SyncSecretsError> {
    if !auth_file.is_file() {
        return Ok(SyncSecretsResult::auth_file_missing());
    }

    let Ok(auth_contents) = fs::read(auth_file) else {
        return Ok(SyncSecretsResult::auth_identity_missing());
    };
    let Ok(active) = serde_json::from_slice::<Value>(&auth_contents) else {
        return Ok(SyncSecretsResult::auth_identity_missing());
    };
    let Some(auth_key) = auth::identity_key_from_auth_json(&active) else {
        return Ok(SyncSecretsResult::auth_identity_missing());
    };
    if !locks.contains(auth_file) {
        return Err(SyncSecretsError::Unlocked);
    }
    let auth_hash = shared_fs::sha256_bytes(&auth_contents);
    #[cfg(test)]
    tests::after_snapshot(auth_file);

    let auth_last_refresh = active["last_refresh"].as_str();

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

            let Ok(contents) = fs::read(&path) else {
                result.skipped += 1;
                continue;
            };
            let Ok(secret) = serde_json::from_slice::<Value>(&contents) else {
                result.skipped += 1;
                continue;
            };
            if auth::identity_key_from_auth_json(&secret).as_ref() != Some(&auth_key) {
                result.skipped += 1;
                continue;
            }

            let snapshot_hash = shared_fs::sha256_bytes(&contents);
            #[cfg(test)]
            tests::after_snapshot(&path);

            let secret_hash = shared_fs::sha256_file(&path).map_err(|source| {
                SyncSecretsError::HashSecretFile {
                    path: path.clone(),
                    source,
                }
            })?;
            // The file may have rotated since we read its identity and refresh time.
            if secret_hash != snapshot_hash || !locks.contains(&path) {
                result.skipped += 1;
                result.refused.push(RefusedSync {
                    path,
                    reason: SyncRefusal::SecretChanged,
                });
                continue;
            }
            if secret_hash == auth_hash {
                result.skipped += 1;
                continue;
            }

            if let Some(reason) = sync_refusal(&active, &secret) {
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
            write_timestamp_for_target(profile, &path, auth_last_refresh, timestamp_policy)?;
            result.synced += 1;
            result.updated_files.push(path);
        }
    }

    // The cache is keyed by basename. A refused secret can own this same timestamp.
    let active_timestamp = paths::resolve_secret_timestamp_path(profile, auth_file);
    if !result.refused.iter().any(|target| {
        paths::resolve_secret_timestamp_path(profile, &target.path) == active_timestamp
    }) {
        write_timestamp_for_target(profile, auth_file, auth_last_refresh, timestamp_policy)?;
    }

    Ok(result)
}

/// Check a same-identity copy in either direction. The reason codes use
/// the active-to-stored convention, with the source as the candidate.
pub fn sync_refusal(source: &Value, destination: &Value) -> Option<SyncRefusal> {
    let mut stored_tokens = auth::real_refresh_tokens(destination);
    let stored = stored_tokens.next()?;
    let mut active_tokens = auth::real_refresh_tokens(source);
    let Some(candidate) = active_tokens.next() else {
        return Some(SyncRefusal::ActiveLacksRefreshToken);
    };
    let refresh_time = |doc: &Value| doc["last_refresh"].as_str().and_then(parse_refresh_time);
    match (refresh_time(source), refresh_time(destination)) {
        (Some(a), Some(b)) if a > b => None,
        (Some(a), Some(b)) if a < b => Some(SyncRefusal::ActiveOlderThanSecret),
        (Some(_), Some(_))
            if candidate == stored
                && stored_tokens.all(|token| token == stored)
                && active_tokens.all(|token| token == stored) =>
        {
            None
        }
        _ => Some(SyncRefusal::RefreshOrderUnknown),
    }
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
        let timestamp = cache_dir.join("alpha.json.timestamp");
        std::fs::write(&timestamp, "original").expect("seed timestamp");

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
        if result.synced == 0 {
            assert_eq!(std::fs::read_to_string(timestamp).unwrap(), "original");
        }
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

    thread_local! {
        static REPLACEMENT: std::cell::Cell<Option<(&'static str, String)>> = const { std::cell::Cell::new(None) };
    }

    // Reproduce a rename between reads without timing a second thread.
    pub(super) fn after_snapshot(path: &std::path::Path) {
        if let Some((name, bytes)) = REPLACEMENT.take() {
            if path.file_name().unwrap() == name {
                crate::fs::write_atomic(path, bytes.as_bytes(), crate::fs::SECRET_FILE_MODE)
                    .unwrap();
            } else {
                REPLACEMENT.set(Some((name, bytes)));
            }
        }
    }

    #[test]
    fn sync_during_active_switch_keeps_stored_account() {
        let old = auth_json(PAYLOAD_ALPHA, "acct_001", "old", "2025-01-18T12:34:56Z");
        let next = auth_json(PAYLOAD_BETA, "acct_002", "new", "2025-01-20T12:34:56Z");
        REPLACEMENT.set(Some(("auth.json", next)));
        let (before, after, result) = sync_active_over_secret(old, refresh_capable_secret());
        assert!(REPLACEMENT.take().is_none());
        assert!(after == before);
        assert_eq!(result.synced, 0);
        assert_eq!(result.refused[0].reason, SyncRefusal::ActiveOlderThanSecret);
    }

    #[test]
    fn sync_during_stored_rotation_keeps_rotated_secret() {
        let active = auth_json(PAYLOAD_ALPHA, "acct_001", "active", "2025-01-20T12:34:56Z");
        let rotated = auth_json(PAYLOAD_ALPHA, "acct_001", "rotated", "2025-01-21T12:34:56Z");
        REPLACEMENT.set(Some(("alpha.json", rotated.clone())));
        let (_, after, result) = sync_active_over_secret(active, refresh_capable_secret());
        assert!(REPLACEMENT.take().is_none());
        assert!(after == rotated.as_bytes());
        assert_eq!(result.synced, 0);
        assert_eq!(result.skipped, 1);
        assert_eq!(result.refused.len(), 1);
        assert_eq!(result.refused[0].reason, SyncRefusal::SecretChanged);
        assert!(result.updated_files.is_empty());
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
    fn sync_refuses_a_refresh_capable_secret_when_last_refresh_gives_no_ordering() {
        let doc = |refresh_token: &str, last_refresh: Option<&str>| match last_refresh {
            Some(value) => auth_json(PAYLOAD_ALPHA, "acct_001", refresh_token, value),
            None => format!(
                r#"{{"tokens":{{"access_token":"{}","id_token":"{}","refresh_token":"{refresh_token}","account_id":"acct_001"}}}}"#,
                token(PAYLOAD_ALPHA),
                token(PAYLOAD_ALPHA),
            ),
        };
        let valid = Some("2025-01-19T12:34:56Z");
        let mut failures = Vec::new();
        for (active, secret) in [
            (None, valid),
            (valid, None),
            (Some("  "), valid),
            (valid, Some("  ")),
            (Some("not a time"), valid),
            (valid, Some("not a time")),
            (valid, valid),
            (Some("2025-01-19T14:34:56+02:00"), valid),
        ] {
            let (before, after, result) =
                sync_active_over_secret(doc("refresh_new", active), doc("refresh_old", secret));
            if after != before
                || result.synced != 0
                || result.skipped != 1
                || !result.updated_files.is_empty()
                || result.refused.len() != 1
                || result.refused[0].reason.code() != "refresh-order-unknown"
            {
                failures.push((active, secret));
            }
        }
        assert!(
            failures.is_empty(),
            "unexpected sync results for {failures:?}"
        );
    }

    #[test]
    fn identical_documents_skip_even_when_refresh_order_is_unknown() {
        let doc = auth_json(PAYLOAD_ALPHA, "acct_001", "refresh_keep", "");
        let (before, after, result) = sync_active_over_secret(doc.clone(), doc);
        assert_eq!(after, before);
        assert_eq!(result.skipped, 1);
        assert_eq!(result.synced, 0);
        assert!(result.refused.is_empty());
    }

    #[test]
    fn sync_replaces_on_equal_times_only_for_the_same_refresh_token() {
        let active = auth_json(
            PAYLOAD_ALPHA,
            "acct_001",
            "refresh_keep",
            "2025-01-19T14:34:56+02:00",
        );
        let (_, after, result) = sync_active_over_secret(active.clone(), refresh_capable_secret());
        assert_eq!(after, active.into_bytes());
        assert_eq!(result.synced, 1);
        assert!(result.refused.is_empty());
    }

    #[test]
    fn sync_compares_fractional_seconds_and_time_zones() {
        let doc = |token, time| auth_json(PAYLOAD_ALPHA, "acct_001", token, time);
        for (case, (active, secret, replaced)) in [
            ("2025-01-19T12:34:56.5Z", "2025-01-19T12:34:56Z", true),
            ("2025-01-19T12:34:56Z", "2025-01-19T12:34:56.5Z", false),
            ("2025-01-19T13:00:00+02:00", "2025-01-19T12:00:00Z", false),
            ("2025-01-19T13:00:00Z", "2025-01-19T14:00:00+02:00", true),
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
                assert_eq!(result.refused[0].reason, SyncRefusal::ActiveOlderThanSecret);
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
