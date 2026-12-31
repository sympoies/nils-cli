use anyhow::Result;
use nils_common::fs;
use nils_common::provider_runtime::persistence::{
    CredentialLocks, SyncRefusal, SyncSecretsError, SyncSecretsResult, TimestampPolicy,
    sync_auth_to_locked_secrets, sync_auth_to_matching_secrets,
};
use serde_json::json;

use crate::auth::output::{self, AuthSyncRefusal, AuthSyncResult};
use crate::paths;
use crate::provider_profile::CODEX_PROVIDER_PROFILE;
use std::path::Path;

pub fn run() -> Result<i32> {
    run_with_json(false)
}

pub fn run_with_json(output_json: bool) -> Result<i32> {
    let auth_file = match paths::resolve_auth_file() {
        Some(path) => path,
        None => {
            if output_json {
                output::emit_result(
                    "auth sync",
                    AuthSyncResult {
                        auth_file: String::new(),
                        synced: 0,
                        skipped: 0,
                        failed: 0,
                        updated_files: Vec::new(),
                        refused: Vec::new(),
                    },
                )?;
            }
            return Ok(0);
        }
    };

    let result = match sync(&auth_file) {
        Ok(result) => result,
        Err(err) => {
            let (code, message, details) = match &err {
                SyncSecretsError::HashSecretFile { path, .. } => (
                    "hash-failed",
                    format!("failed to hash {}", path.display()),
                    Some(json!({"path": path.display().to_string()})),
                ),
                _ => ("sync-failed", format!("codex: {err:#}"), None),
            };
            return output::account_output("auth sync", output_json)
                .fail(code, message, details, 1);
        }
    };
    report(&auth_file, result, output_json)
}

pub(crate) fn sync(auth_file: &Path) -> Result<SyncSecretsResult, SyncSecretsError> {
    sync_auth_to_matching_secrets(
        &CODEX_PROVIDER_PROFILE,
        auth_file,
        fs::SECRET_FILE_MODE,
        TimestampPolicy::Strict,
    )
}

pub(super) fn locked(auth_file: &Path, locks: &CredentialLocks) -> Result<SyncSecretsResult> {
    Ok(sync_auth_to_locked_secrets(
        &CODEX_PROVIDER_PROFILE,
        auth_file,
        fs::SECRET_FILE_MODE,
        TimestampPolicy::Strict,
        locks,
    )?)
}

fn report(auth_file: &Path, sync_result: SyncSecretsResult, output_json: bool) -> Result<i32> {
    if !sync_result.auth_file_present || !sync_result.auth_identity_present {
        if output_json {
            output::emit_result(
                "auth sync",
                AuthSyncResult {
                    auth_file: auth_file.display().to_string(),
                    synced: 0,
                    skipped: 1,
                    failed: 0,
                    updated_files: Vec::new(),
                    refused: Vec::new(),
                },
            )?;
        }
        return Ok(0);
    }

    let refused = refusals(&sync_result, !output_json);
    let synced = sync_result.synced;
    let skipped = sync_result.skipped;
    let failed = 0usize;
    let updated_files = sync_result
        .updated_files
        .into_iter()
        .map(|path| path.display().to_string())
        .collect();
    if output_json {
        output::emit_result(
            "auth sync",
            AuthSyncResult {
                auth_file: auth_file.display().to_string(),
                synced,
                skipped,
                failed,
                updated_files,
                refused,
            },
        )?;
    }

    Ok(0)
}

pub(super) fn refusals(sync_result: &SyncSecretsResult, output_text: bool) -> Vec<AuthSyncRefusal> {
    let refused: Vec<AuthSyncRefusal> = sync_result
        .refused
        .iter()
        .map(|refused| AuthSyncRefusal {
            file: refused.path.display().to_string(),
            reason: refused.reason.code(),
        })
        .collect();
    if output_text {
        for refusal in &refused {
            let recovery = if refusal.reason == SyncRefusal::RefreshOrderUnknown.code() {
                ". To replace it explicitly, run auth save --yes <name>"
            } else {
                ""
            };
            eprintln!(
                "codex: kept {} unchanged ({}): refusing to replace its refresh token{recovery}",
                refusal.file, refusal.reason
            );
        }
    }

    refused
}
