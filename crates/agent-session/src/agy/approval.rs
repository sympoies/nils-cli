//! Audited approval of commands and worktree edits in managed agy turns.
//!
//! The bridge approves an `execute` request whose input it understands and a
//! write request confined to the workspace or verified session temp
//! (`write_approval`), only for the bound conversation during an active turn.
//! Each decision goes in a private audit file. The audit never holds the
//! command text or file contents, only a digest and the classified kind.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::write_approval;
use crate::{CliContext, CliError};

const MAX_COMMAND_BYTES: usize = 8 * 1024;

/// Only the command line selects an action. Check the working directory and
/// the types of the observed execute metadata before either approval path.
fn input_understood(raw: &Value, policy: &Policy) -> bool {
    let Some(input) = raw.as_object() else {
        return false;
    };
    input.iter().all(|(key, value)| match key.as_str() {
        "CommandLine" | "toolSummary" => value.is_string(),
        "WaitMsBeforeAsync" => value.is_u64(),
        "Cwd" => value.as_str().is_some_and(|dir| policy.admits_cwd(dir)),
        _ => false,
    })
}

pub(super) struct Policy {
    write_roots: Vec<PathBuf>,
    audit: PathBuf,
    session: String,
}

impl Policy {
    pub(super) fn load(
        context: &CliContext,
        session: &str,
        workspace: &Path,
    ) -> Result<Self, CliError> {
        let dir = context.state_dir.join("agy-approvals");
        crate::ensure_private_dir(&dir)?;
        let mut write_roots = vec![workspace.to_path_buf()];
        if let Some(tmp) = std::env::var_os("TMPDIR").map(PathBuf::from)
            && tmp.is_absolute()
        {
            // Pin the verified backing path for direct writes and execute Cwd.
            write_roots.extend(
                crate::runtime_environment::session_tmp::verified_private_dir(
                    &context.state_dir,
                    session,
                    &tmp,
                ),
            );
        }
        Ok(Self {
            write_roots,
            audit: dir.join(format!("{session}.jsonl")),
            session: session.to_owned(),
        })
    }

    /// A policy for tests that never expect a permission request.
    #[cfg(test)]
    pub(super) fn deny_all() -> Self {
        Self {
            write_roots: Vec::new(),
            audit: PathBuf::from("/nonexistent/agy-approvals/deny-all.jsonl"),
            session: String::new(),
        }
    }

    fn admits_cwd(&self, dir: &str) -> bool {
        Path::new(dir).is_absolute()
            && !Path::new(dir)
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            && fs::canonicalize(dir).is_ok_and(|resolved| {
                resolved.is_dir()
                    && self
                        .write_roots
                        .iter()
                        .any(|root| resolved.starts_with(root))
            })
    }

    /// The `allow_once` option to select for `message`, if the request is
    /// approved. Every permission request is recorded; a request that cannot
    /// be recorded is not approved.
    pub(super) fn decide<'a>(&self, message: &'a Value, conversation: &str) -> Option<&'a str> {
        let params = &message["params"];
        let call = &params["toolCall"];
        let kind = call["kind"].as_str();
        let write = kind.is_some_and(|kind| write_approval::KINDS.contains(&kind));
        let other_conversation = params["sessionId"].as_str() != Some(conversation);
        let (verdict, reason) = if write {
            if other_conversation {
                (false, "other-conversation")
            } else {
                match write_approval::check(params, &self.write_roots) {
                    Ok(()) => (true, "workspace-write"),
                    Err(reason) => (false, reason),
                }
            }
        } else if !input_understood(&call["rawInput"], self) {
            (false, "unexpected-input")
        } else if other_conversation {
            (false, "other-conversation")
        } else if call["kind"] != "execute" {
            (false, "not-execute")
        } else if call
            .get("args")
            .is_some_and(|args| args != &call["rawInput"])
        {
            (false, "unexpected-input")
        } else {
            match call["rawInput"]["CommandLine"].as_str() {
                None => (false, "no-command"),
                Some(line) if line.len() > MAX_COMMAND_BYTES => (false, "command-too-long"),
                Some(line) if line.trim().is_empty() || line.contains('\0') => {
                    (false, "unexpected-input")
                }
                Some(_) => (true, "autonomous-execute"),
            }
        };
        let option = verdict
            .then(|| single_allow_option(&params["options"]))
            .flatten();
        let approved = option.is_some();
        let reason = if verdict && !approved {
            "allow-option-ambiguous"
        } else {
            reason
        };
        let recorded = self.record(approved, reason, call);
        (approved && recorded).then_some(option?)
    }

    /// Reject-only record for a permission request seen before the policy
    /// can answer (session setup). The command itself is only digested.
    pub(super) fn record_setup_denial(&self, message: &Value) {
        let call = &message["params"]["toolCall"];
        self.record(false, "setup", call);
    }

    pub(super) fn reject_outside_turn(&self, message: &Value) {
        self.record(false, "outside-active-turn", &message["params"]["toolCall"]);
    }

    fn record(&self, approved: bool, reason: &str, call: &Value) -> bool {
        let kind = call["kind"].as_str();
        let input = kind
            .filter(|kind| write_approval::KINDS.contains(kind))
            .map(|_| call["rawInput"].to_string());
        let command = input
            .as_deref()
            .or_else(|| call["rawInput"]["CommandLine"].as_str());
        let digest = command.map(|command| {
            Sha256::digest(command.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        });
        let row = json!({
            "schema_version": "agent-session.agy-approval.v1",
            "at_epoch": crate::coordination::now_epoch(),
            "session_id": self.session,
            "decision": if approved { "approve" } else { "deny" },
            "reason": reason,
            "tool_kind": kind.map(|kind| {
                if kind == "execute" || write_approval::KINDS.contains(&kind) {
                    kind
                } else {
                    "other"
                }
            }),
            "command_sha256": digest,
        });
        append_private(&self.audit, &row).is_ok()
    }
}

fn single_allow_option(options: &Value) -> Option<&str> {
    let options = options.as_array()?;
    let mut allow = options
        .iter()
        .filter(|option| option["kind"] == "allow_once");
    let id = allow.next()?.get("optionId")?.as_str()?;
    (!id.is_empty()
        && allow.next().is_none()
        && options
            .iter()
            .filter(|option| option["optionId"].as_str() == Some(id))
            .count()
            == 1)
        .then_some(id)
}

fn append_private(path: &Path, row: &Value) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let mut line = serde_json::to_vec(row)?;
    line.push(b'\n');
    file.write_all(&line)
}
