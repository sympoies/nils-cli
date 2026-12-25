//! Audited approval of commands, reads and worktree edits in managed agy turns.
//!
//! The bridge approves an `execute` or `read_file` request whose input it
//! understands and a write request confined to the workspace or verified session temp
//! (`write_approval`), only for the bound conversation during an active turn.
//! Each decision goes in a private audit file. The audit never holds the
//! command text or file contents, only a digest and the classified kind.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::write_approval;
use crate::{CliContext, CliError};

const MAX_COMMAND_BYTES: usize = 8 * 1024;
const MAX_FIELD_NAME_BYTES: usize = 64;

/// Only the command line selects an action. Check the working directory and
/// the types of the observed execute metadata before either approval path.
/// Returns the first field that is unknown or has a refused value.
fn refused_field<'a>(input: &'a Map<String, Value>, policy: &Policy) -> Option<&'a str> {
    input
        .iter()
        .find(|(key, value)| {
            !match key.as_str() {
                "CommandLine" | "toolSummary" => value.is_string(),
                // agy 1.6.2 adds the timeout to a command it expects to run long.
                "WaitMsBeforeAsync" | "NotificationTimeoutSeconds" => value.is_u64(),
                "Cwd" => value.as_str().is_some_and(|dir| policy.admits_cwd(dir)),
                _ => false,
            }
        })
        .map(|(key, _)| key.as_str())
}

/// Returns the first `read_file` field that is unknown or has a refused value.
/// The path is not confined: an approved command can read the same files.
fn refused_read_field(input: &Map<String, Value>) -> Option<&str> {
    input
        .iter()
        .find(|(key, value)| {
            !match key.as_str() {
                "Path" => value.as_str().is_some_and(|path| {
                    Path::new(path).is_absolute()
                        && path.len() <= MAX_COMMAND_BYTES
                        && !path.contains('\0')
                }),
                "StartLine" | "EndLine" | "ByteOffset" => value.is_u64(),
                // agy 1.6.4 adds the document options to a PDF read by itself.
                "DocumentOptions" => only_member(value, "ContentLayers")
                    .and_then(Value::as_array)
                    .is_some_and(|layers| layers.iter().all(Value::is_string)),
                "ImageOptions" => {
                    only_member(value, "MediaResolution").is_some_and(Value::is_string)
                }
                _ => false,
            }
        })
        .map(|(key, _)| key.as_str())
}

/// The value of `key` in an object that has no other member.
fn only_member<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_object()
        .filter(|object| object.len() == 1)?
        .get(key)
}

/// The provider chooses the name, so keep only a short identifier.
fn recorded_field_name(name: &str) -> &str {
    let identifier = (1..=MAX_FIELD_NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if identifier { name } else { "invalid-name" }
}

pub(super) fn audit_path(context: &CliContext, session: &str) -> PathBuf {
    context
        .state_dir
        .join("agy-approvals")
        .join(format!("{session}.jsonl"))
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
            audit: audit_path(context, session),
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
        let read = kind == Some("read");
        let other_conversation = params["sessionId"].as_str() != Some(conversation);
        let input = call["rawInput"].as_object();
        let field = input.filter(|_| !write).and_then(|input| {
            if read {
                refused_read_field(input)
            } else {
                refused_field(input, self)
            }
        });
        let (verdict, reason) = if write {
            if other_conversation {
                (false, "other-conversation")
            } else {
                match write_approval::check(params, &self.write_roots) {
                    Ok(()) => (true, "workspace-write"),
                    Err(reason) => (false, reason),
                }
            }
        } else if input.is_none() || field.is_some() {
            (false, "unexpected-input")
        } else if other_conversation {
            (false, "other-conversation")
        } else if !read && call["kind"] != "execute" {
            (false, "not-execute")
        } else if call
            .get("args")
            .is_some_and(|args| args != &call["rawInput"])
        {
            (false, "unexpected-input")
        } else if read {
            if call["name"] == "read_file" && call["rawInput"].get("Path").is_some() {
                (true, "autonomous-read")
            } else {
                (false, "unexpected-input")
            }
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
        let recorded = self.record(approved, reason, field, call);
        (approved && recorded).then_some(option?)
    }

    /// Reject-only record for a permission request seen before the policy
    /// can answer (session setup). The command itself is only digested.
    pub(super) fn record_setup_denial(&self, message: &Value) {
        let call = &message["params"]["toolCall"];
        self.record(false, "setup", None, call);
    }

    pub(super) fn reject_outside_turn(&self, message: &Value) {
        let call = &message["params"]["toolCall"];
        self.record(false, "outside-active-turn", None, call);
    }

    fn record(&self, approved: bool, reason: &str, field: Option<&str>, call: &Value) -> bool {
        let kind = call["kind"].as_str();
        let input = kind
            .filter(|kind| *kind == "read" || write_approval::KINDS.contains(kind))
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
            "refused_field": field.map(recorded_field_name),
            "tool_kind": kind.map(|kind| {
                if matches!(kind, "execute" | "read") || write_approval::KINDS.contains(&kind) {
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
