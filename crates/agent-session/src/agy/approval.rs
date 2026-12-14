//! Scoped approval of delivery commands in the restricted profile.
//!
//! The bridge rejects every permission request except an `execute` request
//! for one of: the recipient's own inbox read, a plain `git` or `forge-cli`
//! command, or a command string declared in the workspace's `VALIDATION.toml`.
//! Every decision is appended to a private audit file. The audit never holds
//! the command text, only its digest and the classified program.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::permission;
use crate::{CliContext, CliError};

const VALIDATION_FILE: &str = "VALIDATION.toml";
const VALIDATION_LIMIT: u64 = 64 * 1024;
const MAX_COMMAND_BYTES: usize = 8 * 1024;

/// Git subcommands that deliver work. Anything else, including aliases, is
/// refused: it could run another program.
const GIT_SUBCOMMANDS: &[&str] = &[
    "add",
    "blame",
    "branch",
    "checkout",
    "cherry-pick",
    "commit",
    "describe",
    "diff",
    "fetch",
    "grep",
    "log",
    "ls-files",
    "ls-remote",
    "merge",
    "merge-base",
    "mv",
    "pull",
    "push",
    "rebase",
    "remote",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "rm",
    "show",
    "show-ref",
    "stash",
    "status",
    "switch",
    "tag",
];
/// The only options accepted before the subcommand.
const GIT_GLOBAL_OPTIONS: &[&str] = &["--no-pager", "--no-optional-locks", "-P"];
/// Options, anywhere, that run another program or write an arbitrary file.
const GIT_REFUSED_OPTIONS: &[&str] = &[
    "--exec",
    "-x",
    "--upload-pack",
    "--receive-pack",
    "--open-files-in-pager",
    "-O",
    "--output",
    "--config-env",
    "--exec-path",
];

/// What an approved command line is.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Class {
    Git(String),
    ForgeCli,
    Validation,
}

/// Split one simple command into words, or `None` when the line could do
/// anything a single plain command does not (lists, pipes, redirects,
/// substitutions, globs, line breaks, unterminated quotes).
fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        '\n' | '\r' => return None,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' | '!' | '\n' | '\r' => return None,
                        c => word.push(c),
                    }
                }
            }
            '~' if !in_word => return None,
            ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '$' | '\\' | '*' | '?' | '[' | ']'
            | '{' | '}' | '!' | '#' | '\n' | '\r' => return None,
            c if c.is_control() => return None,
            c => {
                in_word = true;
                word.push(c);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

fn refused_git_option(arg: &str) -> bool {
    GIT_REFUSED_OPTIONS
        .iter()
        .any(|option| arg == *option || arg.starts_with(&format!("{option}=")))
}

fn classify_git(args: &[String]) -> Result<Class, &'static str> {
    let mut rest = args.iter();
    let subcommand = loop {
        let arg = rest.next().ok_or("git-subcommand-missing")?;
        if !arg.starts_with('-') {
            break arg;
        }
        if !GIT_GLOBAL_OPTIONS.contains(&arg.as_str()) {
            return Err("git-global-option-refused");
        }
    };
    if !GIT_SUBCOMMANDS.contains(&subcommand.as_str()) {
        return Err("git-subcommand-refused");
    }
    if rest.any(|arg| refused_git_option(arg)) {
        return Err("git-option-refused");
    }
    Ok(Class::Git(subcommand.clone()))
}

/// Classify one command line, or return the reason it is not approved.
pub(super) fn classify(command: &str, validation: &[String]) -> Result<Class, &'static str> {
    if command.len() > MAX_COMMAND_BYTES {
        return Err("command-too-long");
    }
    if validation.iter().any(|declared| declared == command) {
        return Ok(Class::Validation);
    }
    let words = words(command).ok_or("not-a-plain-command")?;
    match words.split_first() {
        Some((program, rest)) if program == "git" => classify_git(rest),
        Some((program, _)) if program == "forge-cli" => Ok(Class::ForgeCli),
        _ => Err("not-allowlisted"),
    }
}

/// The workspace's declared validation commands. The file is the nearest
/// Git root's, or the cwd's outside a checkout.
fn declared_validation(cwd: &Path) -> Vec<String> {
    let root = cwd
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok())
        .unwrap_or(cwd);
    let Some(text) = read_declaration(&root.join(VALIDATION_FILE)) else {
        return Vec::new();
    };
    let Ok(document) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    document
        .get("validation")
        .and_then(|item| item.as_array_of_tables())
        .into_iter()
        .flat_map(|tables| tables.iter())
        .filter_map(|table| table.get("commands")?.as_array())
        .flat_map(|commands| commands.iter())
        .filter_map(|command| command.as_str().map(str::to_owned))
        .collect()
}

/// A regular file (never a link) of at most [`VALIDATION_LIMIT`] bytes.
fn read_declaration(path: &Path) -> Option<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(VALIDATION_LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= VALIDATION_LIMIT).then_some(text)
}

pub(super) struct Policy {
    inbox_read: Option<String>,
    validation: Vec<String>,
    audit: PathBuf,
    session: String,
}

impl Policy {
    pub(super) fn load(
        context: &CliContext,
        session: &str,
        cwd: &Path,
        inbox_read: Option<String>,
    ) -> Result<Self, CliError> {
        let dir = context.state_dir.join("agy-approvals");
        crate::ensure_private_dir(&dir)?;
        Ok(Self {
            inbox_read,
            validation: declared_validation(cwd),
            audit: dir.join(format!("{session}.jsonl")),
            session: session.to_owned(),
        })
    }

    /// A policy for tests that never expect a permission request.
    #[cfg(test)]
    pub(super) fn deny_all() -> Self {
        Self {
            inbox_read: None,
            validation: Vec::new(),
            audit: PathBuf::from("/nonexistent/agy-approvals/deny-all.jsonl"),
            session: String::new(),
        }
    }

    /// The `allow_once` option to select for `message`, if the request is
    /// approved. Every permission request is recorded; a request that cannot
    /// be recorded is not approved.
    pub(super) fn decide<'a>(&self, message: &'a Value, conversation: &str) -> Option<&'a str> {
        let params = &message["params"];
        let command = params["toolCall"]["rawInput"]["CommandLine"].as_str();
        let option =
            permission::inbox_read_option(message, conversation, self.inbox_read.as_deref());
        let (verdict, reason, program, subcommand) = if option.is_some() {
            (true, "inbox-read", Some("agent-session"), None)
        } else if params["sessionId"].as_str() != Some(conversation) {
            (false, "other-conversation", None, None)
        } else if params["toolCall"]["kind"] != "execute" {
            (false, "not-execute", None, None)
        } else {
            match command.map(|command| classify(command, &self.validation)) {
                Some(Ok(Class::Git(sub))) => (true, "allowlisted", Some("git"), Some(sub)),
                Some(Ok(Class::ForgeCli)) => (true, "allowlisted", Some("forge-cli"), None),
                Some(Ok(Class::Validation)) => (true, "validation", Some("validation"), None),
                Some(Err(reason)) => (false, reason, None, None),
                None => (false, "no-command", None, None),
            }
        };
        let option = option.or_else(|| {
            verdict
                .then(|| single_allow_option(&params["options"]))
                .flatten()
        });
        let approved = verdict && option.is_some();
        let reason = if verdict && !approved {
            "allow-option-ambiguous"
        } else {
            reason
        };
        let recorded = self.record(approved, reason, program, subcommand, command);
        (approved && recorded).then_some(option?)
    }

    fn record(
        &self,
        approved: bool,
        reason: &str,
        program: Option<&str>,
        subcommand: Option<String>,
        command: Option<&str>,
    ) -> bool {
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
            "program": program,
            "subcommand": subcommand,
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
