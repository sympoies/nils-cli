//! The receipt and input fence survive the native observer's record-lock handoff.
use super::*;
use std::path::{Path, PathBuf};

const INPUT_LOCK: &str = "conversation-clear-input.lock";
const RESUME_INPUT_LOCK: &str = "conversation-resume-input.lock";

fn input_file(dir: &Path, name: &str, create: bool) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(dir.join(name))
}

/// Quiescence already holds the registry lock. Clear takes the same lock
/// before claiming input, so a wake cannot pass between the check and the fence.
pub(crate) fn input_fenced(dir: &Path) -> bool {
    fenced(dir, INPUT_LOCK)
}

pub(crate) fn resume_input_fenced(dir: &Path) -> bool {
    fenced(dir, RESUME_INPUT_LOCK)
}

fn fenced(dir: &Path, name: &str) -> bool {
    match input_file(dir, name, false) {
        Ok(file) => !lock_input(&file, libc::LOCK_SH),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Probes take a shared lock so concurrent probes coexist; only an
/// exclusive hold reports the input as fenced.
fn lock_input(file: &fs::File, operation: libc::c_int) -> bool {
    // SAFETY: flock borrows the valid descriptor owned by file.
    unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) == 0 }
}

/// Acquired under the record lock. Only the open descriptor owns input,
/// so an interrupted sender cannot leave a stale reservation.
pub(crate) fn fence_resume_input(dir: &Path) -> Option<fs::File> {
    let file = input_file(dir, RESUME_INPUT_LOCK, true).ok()?;
    lock_input(&file, libc::LOCK_EX).then_some(file)
}

pub(crate) fn ensure_input_available(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<(), CliError> {
    let dir = session_dir(context, &record.id);
    if input_fenced(&dir) {
        return Err(error(
            "conversation-clear-in-progress",
            "the conversation clear owns session input",
            record,
        ));
    }
    if record.agent == "codex" && resume_input_fenced(&dir) {
        return Err(error(
            "conversation-resume-in-progress",
            "Codex resume is awaiting confirmation. Check the active conversation before sending.",
            record,
        ));
    }
    Ok(())
}

const RECEIPTS: &str = "clear-receipts";
const RECEIPT_SCHEMA: &str = "agent-session.clear-receipt.v1";

#[derive(Debug, Serialize)]
pub(super) struct Receipt {
    schema_version: &'static str,
    clear_id: String,
    id: String,
    session_incarnation: String,
    provider: String,
    old_provider_session_id: Option<String>,
    new_provider_session_id: Option<String>,
    prompt_sha256: Option<String>,
    // Null means a submit was attempted but could not be positively reported.
    prompt_sent: Option<bool>,
    outcome: &'static str,
    error_code: Option<String>,
    idle_diagnostic: Option<serde_json::Value>,
    started_at: String,
    clear_submitted_at: Option<String>,
    clear_confirmed_at: Option<String>,
    prompt_submitted_at: Option<String>,
    finished_at: Option<String>,
}

/// The readable clear receipts of this session.
fn receipts(
    context: &CliContext,
    record: &SessionRecord,
) -> impl Iterator<Item = serde_json::Value> {
    let entries = fs::read_dir(session_dir(context, &record.id).join(RECEIPTS));
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| serde_json::from_slice(&fs::read(entry.path()).ok()?).ok())
        .filter(|receipt: &serde_json::Value| {
            receipt["schema_version"] == RECEIPT_SCHEMA
                && receipt["id"] == record.id.as_str()
                && receipt["provider"] == record.agent.as_str()
        })
}

/// The conversations that clears of this session replaced or tried to replace.
/// Each receipt was written while the record was bound to the old one.
pub(super) fn cleared_conversations(context: &CliContext, record: &SessionRecord) -> Vec<String> {
    receipts(context, record)
        .filter_map(|receipt| {
            receipt["old_provider_session_id"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

/// Whether this runtime submitted a clear of the bound conversation that was
/// not confirmed. A receipt from before the current binding does not count: the
/// session can return to a conversation that an earlier clear left.
pub(super) fn submitted_unconfirmed(context: &CliContext, record: &SessionRecord) -> bool {
    let Some(resume) = &record.provider_resume else {
        return false;
    };
    let (Ok(incarnation), Ok(bound_at)) = (
        coordination::incarnation(record),
        resume.captured_at.parse::<Timestamp>(),
    ) else {
        return false;
    };
    receipts(context, record).any(|receipt| {
        receipt["session_incarnation"] == incarnation.as_str()
            && receipt["old_provider_session_id"] == resume.session_id.as_str()
            && matches!(
                receipt["outcome"].as_str(),
                Some("clear-submission-unknown" | "timed-out")
            )
            && receipt["clear_submitted_at"]
                .as_str()
                .and_then(|at| at.parse::<Timestamp>().ok())
                .is_some_and(|submitted_at| submitted_at >= bound_at)
    })
}

/// A managed relaunch advances the generation and assigns a new launch ID.
/// A changed pane alone or a rollback cannot authorize a clear.
pub(super) fn is_claude_relaunch(expected: &SessionRecord, current: &SessionRecord) -> bool {
    expected.agent == "claude"
        && current.agent == expected.agent
        && current.mode == "interactive"
        && current.id == expected.id
        && current.created_at == expected.created_at
        && current.tmux_session == expected.tmux_session
        && expected
            .runtime
            .as_ref()
            .zip(current.runtime.as_ref())
            .is_some_and(|(old, new)| {
                new.generation > old.generation
                    && new.launch_id != old.launch_id
                    && new.tmux_session == current.tmux_session
            })
}

pub(super) struct Attempt {
    path: PathBuf,
    receipt: Receipt,
    prompt: Option<String>,
    input_fence: Option<fs::File>,
    /// The card receipt written before the paste; kept only once the paste is confirmed.
    card: Option<PathBuf>,
}

impl Attempt {
    pub(super) fn start(
        context: &CliContext,
        record: &SessionRecord,
        options: &ClearOptions,
    ) -> Result<Self, CliError> {
        let prompt = options
            .initial_prompt_file
            .as_deref()
            .map(|path| read_prompt(path, record))
            .transpose()?;
        let clear_id = uuid::Uuid::new_v4().to_string();
        let dir = session_dir(context, &record.id).join(RECEIPTS);
        crate::ensure_private_dir(&dir)?;
        let attempt = Self {
            path: dir.join(format!("{clear_id}.json")),
            receipt: Receipt {
                schema_version: RECEIPT_SCHEMA,
                clear_id,
                id: record.id.clone(),
                session_incarnation: coordination::incarnation(record)?,
                provider: record.agent.clone(),
                old_provider_session_id: record
                    .provider_resume
                    .as_ref()
                    .map(|r| r.session_id.clone()),
                new_provider_session_id: None,
                prompt_sha256: prompt
                    .as_ref()
                    .map(|text| coordination::digest_bytes(text.as_bytes())),
                prompt_sent: Some(false),
                outcome: "admitting",
                error_code: None,
                idle_diagnostic: None,
                started_at: Timestamp::now().to_string(),
                clear_submitted_at: None,
                clear_confirmed_at: None,
                prompt_submitted_at: None,
                finished_at: None,
            },
            prompt,
            input_fence: None,
            card: None,
        };
        attempt.write()?;
        Ok(attempt)
    }

    pub(super) fn retarget(
        &mut self,
        current: &SessionRecord,
        deferral: &coordination::wake_deferral::Guard<'_>,
    ) -> Result<(), CliError> {
        let incarnation = coordination::incarnation(current)?;
        deferral.retarget(&incarnation)?;
        self.receipt.session_incarnation = incarnation;
        self.write()
    }

    pub(super) fn fence_input(
        &mut self,
        context: &CliContext,
        record: &SessionRecord,
    ) -> Result<(), CliError> {
        crate::restart::ensure_not_fenced(context, record)?;
        let locked = coordination::lock_registry_observational(context)?;
        coordination::ensure_notification_submission_not_in_progress(
            &locked.registry,
            &record.id,
            &self.receipt.session_incarnation,
        )?;
        let file =
            input_file(&session_dir(context, &record.id), INPUT_LOCK, true).map_err(|_| {
                error(
                    "conversation-operation-unavailable",
                    "conversation input fence is unavailable",
                    record,
                )
            })?;
        if !lock_input(&file, libc::LOCK_EX) {
            return Err(error(
                "conversation-operation-busy",
                "another clear owns conversation input",
                record,
            ));
        }
        self.input_fence = Some(file);
        Ok(())
    }

    pub(super) fn admitting(&self) -> bool {
        self.receipt.outcome == "admitting"
    }

    pub(super) fn refused_clear(&mut self) {
        self.receipt.outcome = "refused";
        self.receipt.clear_submitted_at = None;
    }

    pub(super) fn submitted_clear(&mut self) -> Result<(), CliError> {
        self.receipt.outcome = "clear-submission-unknown";
        self.receipt.clear_submitted_at = Some(Timestamp::now().to_string());
        self.write()
    }

    pub(super) fn confirmed_clear(&mut self, session_id: &str) -> Result<(), CliError> {
        self.receipt.outcome = "clear-confirmed";
        self.receipt.new_provider_session_id = Some(session_id.into());
        self.receipt.clear_confirmed_at = Some(Timestamp::now().to_string());
        self.write()
    }

    pub(super) fn submit_prompt(
        &mut self,
        context: &CliContext,
        record: &SessionRecord,
        tmux: &Path,
        lock: crate::SessionRecordLock,
    ) -> Result<(), CliError> {
        let Some(prompt) = self.prompt.as_deref() else {
            return Ok(());
        };
        // agy input goes through the bridge, never the read-only pane: there
        // is no composer to check and no TUI paste to confirm (#4934).
        let agy = record.agent == AgentKind::Agy.as_str();
        if !agy {
            let deadline = Instant::now() + crate::send::guarded_hold_budget(record, false);
            check_composer(context, record, tmux, deadline)?;
        }
        let mut manual = crate::ManualInputSection::new(lock);
        if record.agent == "codex" {
            codex_app_server::ensure_manual_input_capability(context, record)?;
            crate::codex_account::authorize_terminal_input_locked(context, &mut record.clone())?;
        }
        if let Some(new_provider_session_id) = self.receipt.new_provider_session_id.as_deref() {
            self.card = super::clear_card::save(
                context,
                &record.id,
                &record.agent,
                &self.receipt.clear_id,
                new_provider_session_id,
                prompt,
            );
        }
        self.receipt.outcome = "prompt-submission-unknown";
        self.receipt.prompt_submitted_at = Some(Timestamp::now().to_string());
        self.receipt.prompt_sent = None;
        self.write()?;
        let unconfirmed = || {
            error(
                "conversation-initial-prompt-unconfirmed",
                "initial prompt submission is unconfirmed; inspect the bound conversation before sending again",
                record,
            )
        };
        let result = if agy {
            // A terminal response or observed provider work proves the prompt
            // reached the provider; the production hold budget covers the
            // bridge's login refresh and the dispatch's own evidence wait.
            let wait = crate::send::guarded_hold_budget(record, false);
            match crate::agy::dispatch_prompt(context, record, prompt, wait, None) {
                Ok(_) | Err(crate::agy::SendRefusal::NoProviderWork) => Ok(()),
                // The prompt reached agy, but its turn had only the quota error.
                Err(crate::agy::SendRefusal::QuotaExhausted { resets_at }) => {
                    self.receipt.outcome = "prompt-submitted";
                    self.receipt.prompt_sent = Some(true);
                    let mut err = error(
                        crate::agy::QUOTA_EXHAUSTED,
                        "the conversation was cleared and the initial prompt was submitted, but its turn ended with a quota error; it is not sent again",
                        record,
                    );
                    let details = err.details_mut().get_or_insert_with(|| json!({}));
                    details["resets_at"] = json!(resets_at.and_then(crate::agy::epoch_text));
                    Err(err)
                }
                Err(_) => Err(unconfirmed()),
            }
        } else {
            crate::send::input::send_conversation_input_unlocked(
                context,
                record,
                prompt,
                tmux,
                Some(&mut manual),
                crate::PasteMode::Bracketed,
            )
            .map_err(|err| match err {
                ConversationInputError::Refused(err) => {
                    self.receipt.outcome = "clear-confirmed";
                    self.receipt.prompt_sent = Some(false);
                    self.receipt.prompt_submitted_at = None;
                    err
                }
                ConversationInputError::Unconfirmed(_) => unconfirmed(),
            })
        };
        result?;
        self.receipt.prompt_sent = Some(true);
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        result: Result<ResultView, CliError>,
    ) -> Result<ResultView, CliError> {
        if self.receipt.prompt_sent != Some(true)
            && let Some(card) = self.card.take()
        {
            let _ = fs::remove_file(card);
        }
        self.receipt.finished_at = Some(Timestamp::now().to_string());
        self.receipt.outcome = match &result {
            Ok(_) => "completed",
            Err(err)
                if matches!(
                    err.code(),
                    "conversation-clear-unconfirmed"
                        | "conversation-idle-timeout"
                        | "agy-clear-unconfirmed"
                ) =>
            {
                "timed-out"
            }
            Err(_) if self.receipt.outcome == "admitting" => "refused",
            Err(_) => self.receipt.outcome,
        };
        self.receipt.error_code = result.as_ref().err().map(|err| err.code().to_owned());
        if let Err(err) = &result
            && err.code() == "conversation-idle-timeout"
            && let Some(details) = err.details()
        {
            self.receipt.idle_diagnostic = Some(json!({
                "last_refusal_code": details.get("last_refusal_code"),
                "state": details.get("state"),
                "state_reason": details.get("state_reason"),
                "probe": details.get("probe"),
                "outcome": details.get("outcome"),
            }));
        }
        let path = crate::display_path(&self.path);
        if let Err(mut err) = self.write() {
            let details = err.details_mut().get_or_insert_with(|| json!({}));
            details["receipt_path"] = json!(path);
            return Err(err);
        }
        match result {
            Ok(mut view) => {
                view.receipt_path = Some(path);
                view.receipt = Some(self.receipt);
                Ok(view)
            }
            Err(mut err) => {
                let details = err.details_mut().get_or_insert_with(|| json!({}));
                details["receipt_path"] = json!(path);
                details["receipt"] = json!(self.receipt);
                Err(err)
            }
        }
    }

    fn write(&self) -> Result<(), CliError> {
        write_private_file(
            &self.path,
            &serde_json::to_vec(&self.receipt).expect("clear receipt serializes"),
        )
    }
}

fn read_prompt(path: &Path, record: &SessionRecord) -> Result<String, CliError> {
    let invalid = || {
        error(
            "conversation-initial-prompt-invalid",
            "the initial prompt must be a nonempty UTF-8 text file within the prompt size limit",
            record,
        )
    };
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| invalid())?;
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(invalid());
    }
    let max = crate::provider_prompt::MAX_PROVIDER_PROMPT_BYTES;
    let mut text = String::new();
    file.take(max as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| invalid())?;
    if text.len() > max
        || text.trim().is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(invalid());
    }
    // Providers record a prompt without its surrounding whitespace, so the trimmed
    // text is what is sent and what both receipts digest.
    Ok(text.trim().to_owned())
}
