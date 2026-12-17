//! Audited approval of commands and worktree edits in managed agy turns.
//!
//! The restricted bridge rejects every permission request except an `execute` request
//! for one of: the recipient's own inbox read, a plain `git` or `forge-cli`
//! command, or a command string declared in the workspace's `VALIDATION.toml`;
//! and a write request confined to the workspace or verified session temp
//! (`write_approval`). Autonomous additionally approves understood shell
//! commands during an active turn. Each decision goes in a private audit file.
//! The audit never holds the command text or file contents, only a digest and
//! the classified kind and program.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{LaunchProfile, permission, write_approval};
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
    "--no-index",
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
/// substitutions, globs, comments, line breaks, unterminated quotes).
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
            // The shell starts a comment only at the start of a word; inside
            // a word (`owner/repo#12`) `#` is literal.
            '~' | '#' if !in_word => return None,
            ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '$' | '\\' | '*' | '?' | '[' | ']'
            | '{' | '}' | '!' | '\n' | '\r' => return None,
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

/// Git accepts any unambiguous prefix of a long option and clusters short
/// options with an attached value, so match on prefixes and on the letters.
fn refused_git_option(arg: &str) -> bool {
    if let Some(long) = arg.strip_prefix("--") {
        let name = format!("--{}", long.split('=').next().unwrap_or(""));
        return name.len() > 2
            && GIT_REFUSED_OPTIONS
                .iter()
                .any(|option| option.starts_with("--") && option.starts_with(&name));
    }
    // A numeric argument can precede another option in the same word.
    arg.starts_with('-') && arg.contains(['x', 'O'])
}

/// Check each possible attached value, including after numeric options
/// in a cluster such as `-saF/path` or `-n1f/path`.
fn operand_within_roots(arg: &str, roots: &[PathBuf]) -> bool {
    if !within_roots(arg, roots) {
        return false;
    }
    let Some(short) = arg.strip_prefix('-').filter(|s| !s.starts_with('-')) else {
        return true;
    };
    short
        .char_indices()
        .take_while(|(i, c)| *i == 0 || c.is_ascii_alphanumeric())
        .all(|(i, c)| within_roots(&short[i + c.len_utf8()..], roots))
}

/// A path-like operand (also the value of `--option=value`) must stay inside
/// one of the roots. Nothing relative may climb out with `..`.
fn within_roots(arg: &str, roots: &[PathBuf]) -> bool {
    let value = match arg.split_once('=') {
        Some((_, value)) if arg.starts_with('-') => value,
        _ => arg,
    };
    if value.starts_with('~') || value.starts_with("file:") {
        return false;
    }
    let path = Path::new(value);
    if path
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    !path.is_absolute() || roots.iter().any(|root| path.starts_with(root))
}

fn classify_git(args: &[String], roots: &[PathBuf]) -> Result<Class, &'static str> {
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
    let rest: Vec<_> = rest.collect();
    if rest.iter().any(|arg| refused_git_option(arg)) {
        return Err("git-option-refused");
    }
    if !rest.iter().all(|arg| operand_within_roots(arg, roots)) {
        return Err("path-outside-workspace");
    }
    Ok(Class::Git(subcommand.clone()))
}

/// Classify one command line, or return the reason it is not approved.
pub(super) fn classify(
    command: &str,
    validation: &[String],
    roots: &[PathBuf],
) -> Result<Class, &'static str> {
    if command.len() > MAX_COMMAND_BYTES {
        return Err("command-too-long");
    }
    if validation.iter().any(|declared| declared == command) {
        return Ok(Class::Validation);
    }
    let words = words(command).ok_or("not-a-plain-command")?;
    match words.split_first() {
        Some((program, rest)) if program == "git" => classify_git(rest, roots),
        Some((program, rest)) if program == "forge-cli" => {
            if rest.iter().all(|arg| operand_within_roots(arg, roots)) {
                Ok(Class::ForgeCli)
            } else {
                Err("path-outside-workspace")
            }
        }
        _ => Err("not-allowlisted"),
    }
}

/// The declared validation commands at the admitted workspace root.
fn declared_validation(workspace: &Path) -> Vec<String> {
    let Some(text) = read_declaration(&workspace.join(VALIDATION_FILE)) else {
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
    pub(super) profile: LaunchProfile,
    pub(super) delivery: Option<super::delivery::Server>,
    inbox_read: Option<String>,
    validation: Vec<String>,
    roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
    audit: PathBuf,
    session: String,
}

impl Policy {
    pub(super) fn load(
        context: &CliContext,
        session: &str,
        workspace: &Path,
        inbox_read: Option<String>,
        profile: LaunchProfile,
    ) -> Result<Self, CliError> {
        let dir = context.state_dir.join("agy-approvals");
        crate::ensure_private_dir(&dir)?;
        let mut roots = vec![workspace.to_path_buf()];
        let mut write_roots = match profile {
            LaunchProfile::Restricted => fs::canonicalize(workspace).into_iter().collect(),
            LaunchProfile::Autonomous => vec![workspace.to_path_buf()],
        };
        if let Some(tmp) = std::env::var_os("TMPDIR").map(PathBuf::from)
            && tmp.is_absolute()
        {
            // Pin the verified backing path for direct writes and autonomous
            // execute Cwd. Restricted execute keeps its original roots.
            write_roots.extend(
                crate::runtime_environment::session_tmp::verified_private_dir(
                    &context.state_dir,
                    session,
                    &tmp,
                ),
            );
            roots.push(tmp);
        }
        Ok(Self {
            profile,
            delivery: None,
            inbox_read,
            validation: declared_validation(workspace),
            roots,
            write_roots,
            audit: dir.join(format!("{session}.jsonl")),
            session: session.to_owned(),
        })
    }

    /// A policy for tests that never expect a permission request.
    #[cfg(test)]
    pub(super) fn deny_all() -> Self {
        Self {
            profile: LaunchProfile::Restricted,
            delivery: None,
            inbox_read: None,
            validation: Vec::new(),
            roots: Vec::new(),
            write_roots: Vec::new(),
            audit: PathBuf::from("/nonexistent/agy-approvals/deny-all.jsonl"),
            session: String::new(),
        }
    }

    fn admits_cwd(&self, dir: &str) -> bool {
        if !Path::new(dir).is_absolute() {
            return false;
        }
        match self.profile {
            LaunchProfile::Restricted => within_roots(dir, &self.roots),
            LaunchProfile::Autonomous => {
                !Path::new(dir)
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
        }
    }

    /// The `allow_once` option to select for `message`, if the request is
    /// approved. Every permission request is recorded; a request that cannot
    /// be recorded is not approved.
    pub(super) fn decide<'a>(&self, message: &'a Value, conversation: &str) -> Option<&'a str> {
        let params = &message["params"];
        let call = &params["toolCall"];
        if let Some(server) = self.delivery.as_ref().filter(|server| server.matches(call)) {
            let option = single_allow_option(&params["options"]);
            let admitted = params["sessionId"].as_str() == Some(conversation)
                && option.is_some()
                && server.grant(call, || {
                    self.record(
                        true,
                        "delivery-permission",
                        call,
                        Some("nils-delivery"),
                        None,
                    )
                });
            if !admitted {
                self.record(false, "delivery-tool-refused", call, None, None);
            }
            return option.filter(|_| admitted);
        }
        let kind = params["toolCall"]["kind"].as_str();
        let write = kind.is_some_and(|kind| write_approval::KINDS.contains(&kind));
        let command = params["toolCall"]["rawInput"]["CommandLine"].as_str();
        let option = if self.profile == LaunchProfile::Restricted {
            permission::inbox_read_option(message, conversation, self.inbox_read.as_deref())
        } else {
            None
        };
        let (verdict, reason, program, subcommand) = if write {
            if params["sessionId"].as_str() != Some(conversation) {
                (false, "other-conversation", None, None)
            } else {
                match write_approval::check(params, &self.write_roots) {
                    Ok(()) => (true, "workspace-write", None, None),
                    Err(reason) => (false, reason, None, None),
                }
            }
        } else if !input_understood(&params["toolCall"]["rawInput"], self) {
            (false, "unexpected-input", None, None)
        } else if option.is_some() {
            (true, "inbox-read", Some("agent-session"), None)
        } else if params["sessionId"].as_str() != Some(conversation) {
            (false, "other-conversation", None, None)
        } else if params["toolCall"]["kind"] != "execute" {
            (false, "not-execute", None, None)
        } else if self.profile == LaunchProfile::Autonomous {
            let call = &params["toolCall"];
            if call
                .get("args")
                .is_some_and(|args| args != &call["rawInput"])
            {
                (false, "unexpected-input", None, None)
            } else {
                match command {
                    None => (false, "no-command", None, None),
                    Some(line) if line.len() > MAX_COMMAND_BYTES => {
                        (false, "command-too-long", None, None)
                    }
                    Some(line) if line.trim().is_empty() || line.contains('\0') => {
                        (false, "unexpected-input", None, None)
                    }
                    Some(_) => (true, "autonomous-execute", None, None),
                }
            }
        } else {
            match command.map(|command| classify(command, &self.validation, &self.roots)) {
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
        let recorded = self.record(approved, reason, &params["toolCall"], program, subcommand);
        (approved && recorded).then_some(option?)
    }

    /// Reject-only record for a permission request seen before the policy
    /// can answer (session setup). The command itself is only digested.
    pub(super) fn record_setup_denial(&self, message: &Value) {
        let call = &message["params"]["toolCall"];
        self.record(false, "setup", call, None, None);
    }

    pub(super) fn reject_outside_turn(&self, message: &Value) {
        self.record(
            false,
            "outside-active-turn",
            &message["params"]["toolCall"],
            None,
            None,
        );
    }

    fn record(
        &self,
        approved: bool,
        reason: &str,
        call: &Value,
        program: Option<&str>,
        subcommand: Option<String>,
    ) -> bool {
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
