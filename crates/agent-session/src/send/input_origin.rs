//! Bounded, one-shot evidence of agent-session prompt delivery.
pub(crate) use agent_memory::capture::Origin;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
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
    /// No turn was open at delivery, so only a newer turn can answer the input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    idle: bool,
    /// Set once a hook classified the input. The entry stays as delivery
    /// evidence until it expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    classified_at: Option<u64>,
    #[serde(flatten)]
    origin: Option<Origin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_id: Option<String>,
}
/// Delivered input that no turn had answered when an account switch stopped the
/// runtime. It never contains the text.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct UnansweredInput {
    kind: Kind,
    delivered_at: String,
}
impl Entry {
    fn new(incarnation: &str, bytes: &[u8], kind: Kind, now: u64) -> Self {
        Self {
            kind,
            injection_id: uuid::Uuid::new_v4().to_string(),
            incarnation: incarnation.into(),
            hash: digest(bytes),
            timestamp: now,
            turn: None,
            idle: false,
            classified_at: None,
            origin: match kind {
                Kind::Send => None,
                Kind::Revive | Kind::Notice => Some(Origin::Notice),
                Kind::MailboxWake => Some(Origin::Mailbox),
            },
            archive_id: None,
        }
    }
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
        // A typed prompt with no delivery store must reach the archive
        // spool without waiting for an empty file to sync.
        if entries.is_empty() && !path.exists() {
            return Ok(result);
        }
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
        self.push(session, Entry::new(incarnation, bytes, kind, now))
    }
    fn push(&self, session: &str, entry: Entry) -> io::Result<()> {
        self.update(session, entry.timestamp, |entries| entries.push(entry))
    }
    /// Input delivered to this incarnation since `latest_turn` was the newest.
    fn since_turn(
        &self,
        session: &str,
        incarnation: &str,
        latest_turn: Option<&str>,
    ) -> Vec<Entry> {
        let path = self
            .root
            .join(format!("{}.json", digest(session.as_bytes())));
        let mut entries: Vec<Entry> = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        entries.retain(|entry| {
            entry.incarnation == incarnation && entry.turn.as_deref() == latest_turn
        });
        entries
    }
    /// A hook and notify may report the same prompt. Check and record its
    /// first observation under the same lock that binds the delivery.
    pub(crate) fn claim(
        &self,
        session: &str,
        incarnation: &str,
        text: &str,
        id: &str,
        now: u64,
    ) -> io::Result<Option<Origin>> {
        let hash = digest(text.as_bytes());
        self.update(session, now, |entries| {
            let eligible = |e: &Entry| e.incarnation == incarnation && e.hash == hash;
            if let Some(previous) = entries
                .iter()
                .find(|e| eligible(e) && e.archive_id.as_deref() == Some(id))
            {
                return Ok(previous.origin.clone());
            }
            let observations = self
                .root
                .join(format!("{}.archive-ids", digest(session.as_bytes())));
            if !first_observation(&observations, id)? {
                return Ok(None);
            }
            let Some(entry) = entries
                .iter_mut()
                .find(|e| eligible(e) && e.archive_id.is_none())
            else {
                return Ok(None);
            };
            entry.archive_id = Some(id.into());
            Ok(entry.origin.clone())
        })?
    }

    pub(crate) fn consume_hash(
        &self,
        session: &str,
        incarnation: &str,
        hash: &str,
        now: u64,
    ) -> io::Result<Option<Entry>> {
        self.update(session, now, |entries| {
            let entry = entries.iter_mut().find(|entry| {
                entry.classified_at.is_none()
                    && entry.incarnation == incarnation
                    && entry.hash == hash
            })?;
            entry.classified_at = Some(now);
            Some(entry.clone())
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
pub(crate) fn sender(label: String) -> Result<Origin, crate::CliError> {
    if label.is_empty()
        || label.len() > 64
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || crate::metadata::credential_shaped(&label.to_ascii_lowercase())
    {
        return Err(crate::CliError::usage(
            "invalid-sender",
            "sender must be a non-sensitive label of 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
            None,
        ));
    }
    Ok(Origin::Send { who: Some(label) })
}

/// Remember only archive row ids, separately from expiring deliveries.
/// Even a prompt with no matching delivery can be replayed by notify.
fn first_observation(path: &Path, id: &str) -> io::Result<bool> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    for line in io::BufReader::new(&file).lines() {
        if line? == id {
            return Ok(false);
        }
    }
    writeln!(file, "{id}")?;
    Ok(true)
}

pub(crate) fn for_archive(
    context: &crate::CliContext,
    session: &str,
    runtime: &str,
    row: &agent_memory::Row,
) -> Option<Origin> {
    Store::new(&context.state_dir.join("input-origin"))
        .claim(
            session,
            runtime,
            &row.text,
            &row.id,
            crate::coordination::now_epoch().max(0) as u64,
        )
        .ok()
        .flatten()
}

pub(crate) fn record(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
    text: &str,
    kind: Kind,
) -> Result<(), crate::CliError> {
    record_with_origin(context, record, text, kind, None)
}

pub(crate) fn record_with_origin(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
    text: &str,
    kind: Kind,
    origin: Option<&Origin>,
) -> Result<(), crate::CliError> {
    let Some(runtime) = record.runtime.as_ref() else {
        return Ok(());
    };
    let now = crate::coordination::now_epoch().max(0) as u64;
    let mut entry = Entry::new(&runtime.launch_id, text.as_bytes(), kind, now);
    if let Some(origin) = origin {
        entry.origin = Some(origin.clone());
    }
    if let Some(state) = crate::activity::state_for_view(context, record) {
        entry.idle = state.current_turn.is_none();
        entry.turn = match state.current_turn {
            Some(turn) => turn.provider_turn_id,
            None => state.last_turn.and_then(|turn| turn.provider_turn_id),
        };
    }
    Store::new(&context.state_dir.join("input-origin"))
        .push(&record.id, entry)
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
        .since_turn(&record.id, &runtime.launch_id, latest_turn)
        .iter()
        .any(|entry| now.saturating_sub(entry.timestamp) <= ACKNOWLEDGEMENT_WINDOW)
}
/// Input that reached an idle runtime and never started a turn.
pub(crate) fn unanswered(
    context: &crate::CliContext,
    record: &crate::SessionRecord,
) -> Vec<UnansweredInput> {
    let Some(runtime) = record.runtime.as_ref() else {
        return Vec::new();
    };
    let latest_turn = crate::activity::state_for_view(context, record)
        .and_then(|state| state.last_turn)
        .and_then(|turn| turn.provider_turn_id);
    Store::new(&context.state_dir.join("input-origin"))
        .since_turn(&record.id, &runtime.launch_id, latest_turn.as_deref())
        .into_iter()
        .filter(|entry| entry.idle)
        .filter_map(|entry| {
            let delivered_at = jiff::Timestamp::from_second(entry.timestamp.try_into().ok()?);
            Some(UnansweredInput {
                kind: entry.kind,
                delivered_at: delivered_at.ok()?.to_string(),
            })
        })
        .collect()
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
