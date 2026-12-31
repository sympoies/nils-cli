use anyhow::Result;
use serde_json::json;
use std::path::Path;

use crate::auth;
use crate::auth::output::{self, AuthRemoveResult};
use crate::paths;
use nils_common::fs;
use nils_common::provider_runtime::accounts::{self, ConfirmAction, Confirmation};

pub fn run(target: &str, yes: bool) -> Result<i32> {
    run_with_json(target, yes, false, false)
}

pub fn run_with_json(target: &str, yes: bool, force: bool, output_json: bool) -> Result<i32> {
    if target.is_empty() {
        return usage_error(
            output_json,
            "codex-remove: usage: codex-remove [--yes] [--force] <secret|secret.json>",
        );
    }

    if auth::is_invalid_secret_target(target) {
        if output_json {
            output::emit_error(
                "auth remove",
                "invalid-secret-file-name",
                format!("codex-remove: invalid secret file name: {target}"),
                Some(json!({ "target": target })),
            )?;
        } else {
            eprintln!("codex-remove: invalid secret file name: {target}");
        }
        return Ok(64);
    }

    let secret_dir = match paths::resolve_secret_dir_from_env() {
        Some(path) => path,
        None => {
            if output_json {
                output::emit_error(
                    "auth remove",
                    "secret-dir-not-configured",
                    "codex-remove: CODEX_SECRET_DIR is not configured",
                    None,
                )?;
            } else {
                eprintln!("codex-remove: CODEX_SECRET_DIR is not configured");
                print_secret_dir_setup_hint("codex-remove");
            }
            return Ok(1);
        }
    };

    if !secret_dir.is_dir() {
        if output_json {
            output::emit_error(
                "auth remove",
                "secret-dir-not-found",
                format!(
                    "codex-remove: CODEX_SECRET_DIR not found: {}",
                    secret_dir.display()
                ),
                Some(json!({
                    "secret_dir": secret_dir.display().to_string(),
                })),
            )?;
        } else {
            eprintln!(
                "codex-remove: CODEX_SECRET_DIR not found: {}",
                secret_dir.display()
            );
            print_secret_dir_setup_hint("codex-remove");
        }
        return Ok(1);
    }

    let secret_name = auth::normalize_secret_file_name(target);
    let target_file = secret_dir.join(&secret_name);
    if !target_file.is_file() {
        if output_json {
            output::emit_error(
                "auth remove",
                "target-not-found",
                format!(
                    "codex-remove: secret file not found: {}",
                    target_file.display()
                ),
                Some(json!({
                    "target_file": target_file.display().to_string(),
                })),
            )?;
        } else {
            eprintln!(
                "codex-remove: secret file not found: {}",
                target_file.display()
            );
        }
        return Ok(1);
    }

    let reporter = output::account_output("auth remove", output_json);
    let details = || {
        Some(json!({
            "target_file": target_file.display().to_string(),
            "removed": false,
        }))
    };
    let acquire = || {
        if force {
            auth::writer::acquire(&[&target_file])
        } else {
            auth::writer::account(&target_file, None, false)
        }
    };
    let lock_error = |err: anyhow::Error| {
        reporter.fail(
            "remove-failed",
            format!("codex-remove: {err:#}"),
            details(),
            1,
        )
    };
    let protect_copy = |locks: &nils_common::provider_runtime::persistence::CredentialLocks| {
        auth::remove_guard::protect_copy(
            &target_file,
            &secret_dir,
            paths::resolve_auth_file().as_deref(),
            locks,
        )
    };
    let refuse = || {
        reporter.fail(
            "sole-refresh-token-refused",
            format!(
                "codex-remove: {} may hold the only current refresh token for this identity; use --force to remove it",
                target_file.display()
            ),
            details(),
            1,
        )
    };
    // Do not keep a login locked across interactive input.
    if !yes && !force {
        let locks = match acquire() {
            Ok(locks) => locks,
            Err(err) => return lock_error(err),
        };
        if protect_copy(&locks).is_err() {
            return refuse();
        }
    }

    let action = ConfirmAction::Remove;
    match accounts::confirm(yes, output_json, "codex-remove: remove target file?")? {
        Confirmation::Confirmed => {}
        Confirmation::Required => {
            return reporter.fail(
                action.required_error_code(),
                format!(
                    "codex-remove: {} exists; rerun with --yes to remove",
                    target_file.display()
                ),
                details(),
                action.required_exit_code(),
            );
        }
        Confirmation::Declined => {
            eprintln!(
                "codex-remove: removal declined for {}",
                target_file.display()
            );
            return Ok(action.declined_exit_code());
        }
    }

    // The active login or target may have changed while awaiting confirmation.
    let locks = match acquire() {
        Ok(locks) => locks,
        Err(err) => return lock_error(err),
    };
    if !force && protect_copy(&locks).is_err() {
        return refuse();
    }
    if let Err(err) = std::fs::remove_file(&target_file) {
        if output_json {
            output::emit_error(
                "auth remove",
                "remove-failed",
                format!("codex-remove: failed to remove {}", target_file.display()),
                Some(json!({
                    "target_file": target_file.display().to_string(),
                    "error": err.to_string(),
                })),
            )?;
        } else {
            eprintln!("codex-remove: failed to remove {}", target_file.display());
        }
        return Ok(1);
    }

    remove_target_timestamp(&target_file);

    if output_json {
        output::emit_result(
            "auth remove",
            AuthRemoveResult {
                target_file: target_file.display().to_string(),
                removed: true,
            },
        )?;
    } else {
        println!("codex: removed {}", target_file.display());
    }
    Ok(0)
}

fn usage_error(output_json: bool, message: &str) -> Result<i32> {
    if output_json {
        output::emit_error("auth remove", "invalid-usage", message, None)?;
    } else {
        eprintln!("{message}");
    }
    Ok(64)
}

fn print_secret_dir_setup_hint(prefix: &str) {
    eprintln!("{prefix}: hint: export CODEX_SECRET_DIR=\"$HOME/.config/codex_secrets\"");
    eprintln!("{prefix}: hint: mkdir -p \"$CODEX_SECRET_DIR\" && chmod 700 \"$CODEX_SECRET_DIR\"");
}

fn remove_target_timestamp(target_file: &Path) {
    let Some(timestamp_file) = paths::resolve_secret_timestamp_path(target_file) else {
        return;
    };
    let _ = fs::write_timestamp(&timestamp_file, None);
}
