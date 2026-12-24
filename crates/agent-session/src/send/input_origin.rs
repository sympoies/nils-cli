//! Bounded, one-shot evidence of agent-session prompt delivery.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const WINDOW: u64 = 300;
const CAP: usize = 128;
/// How long delivered input may stay unreported before it stops counting as
/// pending. Claude normally reports a prompt within a second.
const ACKNOWLEDGEMENT_WINDOW: u64 = 15;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Kind {
    Send,
    Notice,
    MailboxWake,
    Revive,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) kind: Kind,
    pub(crate) injection_id: String,
    incarnation: String,
    hash: String,
    timestamp: u64,
    /// The provider's latest turn when the input was delivered.
    #[serde(skip_serializing_if = "Option::is_none")]
    turn: Option<String>,
}
pub(crate) fn digest(text: &[u8]) -> String {
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub(crate) struct Store {
    root: PathBuf,
}
impl Store {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }
    fn update<T>(
        &self,
        session: &str,
        now: u64,
        f: impl FnOnce(&mut Vec<Entry>) -> T,
    ) -> io::Result<T> {
        fs::create_dir_all(&self.root)?;
        let name = digest(session.as_bytes());
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.root.join(format!("{name}.lock")))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let path = self.root.join(format!("{name}.json"));
        let mut entries: Vec<Entry> = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        entries.retain(|entry| entry.timestamp <= now && now - entry.timestamp <= WINDOW);
        let result = f(&mut entries);
        let excess = entries.len().saturating_sub(CAP);
        entries.drain(..excess);
        let bytes = serde_json::to_vec(&entries).map_err(io::Error::other)?;
        nils_common::fs::write_atomic(&path, &bytes, nils_common::fs::SECRET_FILE_MODE)
            .map_err(io::Error::other)?;
        Ok(result)
    }
    #[cfg(test)]
    pub(crate) fn record(
        &self,
        session: &str,
        incarnation: &str,
        bytes: &[u8],
        kind: Kind,
        now: u64,
    ) -> io::Result<()> {
        self.record_after(session, incarnation, None, bytes, kind, now)
    }
    fn record_after(
        &self,
        session: &str,
        incarnation: &str,
        turn: Option<String>,
        bytes: &[u8],
        kind: Kind,
        now: u64,
    ) -> io::Result<()> {
        self.update(session, now, |entries| {
            entries.push(Entry {
                kind,
                injection_id: uuid::Uuid::new_v4().to_string(),
                incarnation: incarnation.into(),
                hash: digest(bytes),
                timestamp: now,
                turn,
            })
        })
    }
    fn latest(&self, session: &str, incarnation: &str) -> Option<Entry> {
        let path = self
            .root
            .join(format!("{}.json", digest(session.as_bytes())));
        let entries: Vec<Entry> = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        entries
            .into_iter()
            .rfind(|entry| entry.incarnation == incarnation)
    }
    pub(crate) fn consume_hash(
        &self,
        session: &str,
        incarnation: &str,
        hash: &str,
        now: u64,
    ) -> io::Result<Option<Entry>> {
        self.update(session, now, |entries| {
            entries
                .iter()
                .position(|entry| entry.incarnation == incarnation && entry.hash == hash)
                .map(|index| entries.remove(index))
        })
    }
    #[cfg(test)]
    pub(crate) fn consume(
        &self,
        session: &str,
        incarnation: &str,
        bytes: &[u8],
        now: u64,
    ) -> io::Result<Option<Entry>> {
        self.consume_hash(session, incarnation, &digest(bytes), now)
    }
}

#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Consume a matching injection record for the calling session.
    Classify(ClassifyArgs),
}
#[derive(Debug, clap::Args)]
struct ClassifyArgs {
    /// Calling managed session id.
    #[arg(long)]
    session: String,
    /// Lowercase SHA-256 of the exact provider prompt bytes.
    #[arg(long)]
    prompt_sha256: String,
    /// Session capability file; defaults to AGENT_SESSION_CAPABILITY_FILE.
    #[arg(long)]
    capability_file: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = crate::OutputFormat::Text)]
    format: crate::OutputFormat,
}
pub(crate) fn format(args: &Args) -> crate::OutputFormat {
    match &args.command {
        Command::Classify(args) => args.format,
    }
}
fn error() -> crate::CliError {
    crate::CliError::runtime(
        "input-origin-unavailable",
        "input origin store unavailable",
        None,
    )
}
pub(crate) fn record(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
    text: &str,
    kind: Kind,
) -> Result<(), crate::CliError> {
    let Some(runtime) = record.runtime.as_ref() else {
        return Ok(());
    };
    let turn = crate::activity::state_for_view(context, record).and_then(|state| {
        match state.current_turn {
            Some(turn) => turn.provider_turn_id,
            None => state.last_turn.and_then(|turn| turn.provider_turn_id),
        }
    });
    Store::new(&context.state_dir.join("input-origin"))
        .record_after(
            &record.id,
            &runtime.launch_id,
            turn,
            text.as_bytes(),
            kind,
            crate::coordination::now_epoch().max(0) as u64,
        )
        .map_err(|_| error())
}
/// Whether input delivered to this runtime has not started a turn yet, given
/// the provider's latest turn. Input that never starts one, such as a local
/// command, stops counting after `ACKNOWLEDGEMENT_WINDOW`.
pub(crate) fn unacknowledged(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
    latest_turn: Option<&str>,
    now: jiff::Timestamp,
) -> bool {
    let Some(runtime) = record.runtime.as_ref() else {
        return false;
    };
    let now = u64::try_from(now.as_second()).unwrap_or_default();
    Store::new(&context.state_dir.join("input-origin"))
        .latest(&record.id, &runtime.launch_id)
        .is_some_and(|entry| {
            entry.turn.as_deref() == latest_turn
                && now.saturating_sub(entry.timestamp) <= ACKNOWLEDGEMENT_WINDOW
        })
}
pub(crate) fn run(context: &crate::CliContext, args: Args) -> i32 {
    let Command::Classify(args) = args.command;
    let result = (|| {
        if args.prompt_sha256.len() != 64
            || !args
                .prompt_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(crate::CliError::usage(
                "invalid-prompt-sha256",
                "prompt hash must be lowercase SHA-256",
                None,
            ));
        }
        let token =
            crate::coordination::capability_token_from_file(args.capability_file.as_deref())?;
        let (record, incarnation) =
            crate::coordination::authenticate_token_observational(context, &args.session, &token)?;
        if crate::non_empty_env("AGENT_SESSION_ID").as_deref() != Some(record.id.as_str())
            || crate::non_empty_env("AGENT_SESSION_RUNTIME_ID").as_deref()
                != Some(incarnation.as_str())
        {
            return Err(crate::CliError::runtime(
                "input-origin-identity-mismatch",
                "caller does not match the authenticated session incarnation",
                None,
            ));
        }
        let entry = Store::new(&context.state_dir.join("input-origin"))
            .consume_hash(
                &record.id,
                &incarnation,
                &args.prompt_sha256,
                crate::coordination::now_epoch().max(0) as u64,
            )
            .map_err(|_| error())?;
        Ok(match entry {
            Some(entry) => {
                serde_json::json!({"source":"agent-session", "kind":entry.kind, "injection_id":entry.injection_id})
            }
            None => serde_json::json!({"source":"unknown"}),
        })
    })();
    match result {
        Ok(value) => crate::render_single_success("input.classify", args.format, &value, |value| {
            format!("{value}\n")
        }),
        Err(err) => crate::render_error("input.classify", args.format, err),
    }
}
