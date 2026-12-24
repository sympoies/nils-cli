//! Durable observations tied to the claim and the original paste fence.
use super::*;
use crate::provider_prompt::receipt_transcript;
use crate::send_submit::cleanup_cursor_cells as cells;

/// The longest prompt whose layout the record keeps; `store::read` caps a file.
const LAYOUT_CHARS: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claude {
    runtime: String,
    fingerprint: String,
    dispatched_at: i64,
    pub(super) turn: activity::PromptTurnBaseline,
    stranded_attempt: String,
    pub(super) transcript: Option<receipt_transcript::Baseline>,
    /// Where the prompt has spaces and newlines, with every other character
    /// masked. Absent for longer prompts and records written without it.
    pub(super) layout: Option<String>,
}

fn layout_of(text: &str) -> Option<String> {
    (text.chars().count() <= LAYOUT_CHARS).then(|| {
        text.chars()
            .map(|c| if matches!(c, ' ' | '\n') { c } else { '.' })
            .collect()
    })
}

/// The cells of a pane that no row of a Claude draft uses: the prompt or
/// indent before it and two after it.
const ROW_MARGIN: usize = 4;

/// The one reading of drawn composer rows that the recorded layout allows, and
/// whether every row break in a pane this wide is accounted for. An unaccounted
/// break may be one a person added or removed. The caller must prove the
/// reading against a digest of the prompt: this alone is not ownership.
pub(super) fn drawn_reading(
    layout: &str,
    rendered: &str,
    columns: usize,
) -> Option<(String, bool)> {
    let width = columns.checked_sub(ROW_MARGIN)?;
    let layout: Vec<char> = layout.chars().collect();
    let rows: Vec<&str> = rendered
        .split('\n')
        .map(|row| row.trim_end_matches(' '))
        .collect();
    let mut reading = String::new();
    let mut explained = true;
    let mut position = 0;
    let mut blank = 0;
    let mut previous = None;
    for (index, row) in rows.iter().enumerate() {
        // A blank row belongs to the break before the next written row.
        if row.is_empty() && index + 1 < rows.len() {
            blank += 1;
            continue;
        }
        if index > 0 {
            let hidden = layout
                .get(position..)?
                .iter()
                .take_while(|mark| **mark != '.')
                .count();
            let gap = &layout[position..position + hidden];
            let newlines = gap.iter().filter(|mark| **mark == '\n').count();
            let shown = row.len() - row.trim_start_matches(' ').len();
            explained &= if newlines > 0 {
                // Each blank row is one of these newlines, and a line that
                // starts here shows its whole indent.
                let indent = gap.iter().rev().take_while(|mark| **mark == ' ').count();
                blank == newlines - usize::from(previous.is_some())
                    && newlines + indent == hidden
                    && shown == indent
            } else {
                // Claude drew this break itself, so what moved down did not
                // fit. More than one space cannot be counted here, and one
                // moves down only from a full row. A word that runs on over
                // rows may start in the room left, so only its first character
                // counts.
                let word = row.trim_start_matches(' ').split(' ').next()?;
                let whole = hidden > 0
                    && layout.get(position + hidden + word.chars().count()) != Some(&'.');
                blank == 0
                    && hidden <= 1
                    && previous
                        .and_then(cells)
                        .zip(unfitted(word, whole))
                        .is_some_and(|(used, next)| {
                            used + hidden + next > width && (shown == 0 || used >= width)
                        })
            };
            let take = hidden.saturating_sub(shown);
            reading.extend(&gap[..take]);
            position += take;
        }
        reading.push_str(row);
        position += row.chars().count();
        blank = 0;
        previous = Some(*row);
    }
    Some((reading, explained))
}

/// The cells of what a row break moved down: a whole word, else one character.
fn unfitted(word: &str, whole: bool) -> Option<usize> {
    if whole {
        cells(word)
    } else {
        cells(word.get(..word.chars().next()?.len_utf8())?)
    }
}

pub(crate) fn capture_claude(
    context: &CliContext,
    record: &SessionRecord,
    request_id: &str,
    text: &str,
    require_idle: bool,
    stranded: &crate::send::stranded::Record,
) -> Result<(), CliError> {
    let launch = record.runtime.as_ref().ok_or_else(store::evidence_error)?;
    let receipt = Receipt::unknown(
        record.id.clone(),
        launch.launch_id.clone(),
        request_id.into(),
    );
    let claim = store::claim_payload(context, &receipt)
        .filter(|claim| claim.matches(text, require_idle))
        .ok_or_else(store::evidence_error)?;
    let evidence = Claude {
        runtime: runtime_binding(record),
        fingerprint: claim.fingerprint,
        dispatched_at: jiff::Timestamp::now().as_second(),
        turn: activity::prompt_turn_baseline(context, record),
        stranded_attempt: stranded.attempt_id().to_owned(),
        transcript: receipt_transcript::Baseline::capture(record),
        layout: layout_of(text),
    };
    let path = store::path(context, &receipt).with_extension("claude");
    if !store::persist_once(&path, &evidence)? {
        return Err(store::evidence_error());
    }
    Ok(())
}

pub(in crate::serve) fn remember_queue(
    context: &CliContext,
    session_id: String,
    launch: String,
    request_id: String,
) -> Result<(), CliError> {
    let receipt = Receipt::unknown(session_id, launch, request_id);
    let evidence = Claude::load(context, &receipt).ok_or_else(store::evidence_error)?;
    let path = store::path(context, &receipt).with_extension("claude-queue");
    store::persist_once(&path, &evidence.fingerprint).map(|_| ())
}

impl Claude {
    pub(super) fn load(context: &CliContext, receipt: &Receipt) -> Option<Self> {
        store::read_json(&store::path(context, receipt).with_extension("claude"))
    }

    pub(super) fn dispatch_time(
        &self,
        context: &CliContext,
        receipt: &Receipt,
    ) -> Option<jiff::Timestamp> {
        dispatch_time(context, receipt, "claude", self.dispatched_at)
    }

    pub(super) fn owned_input(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        text: &str,
    ) -> Option<crate::send::stranded::Record> {
        crate::send::stranded::load(context, record).filter(|stranded| {
            stranded.active()
                && stranded.attempt_id() == self.stranded_attempt
                && stranded.input_sha256 == crate::send_guard::key::input_digest(text)
        })
    }

    pub(super) fn saw_queue(&self, context: &CliContext, receipt: &Receipt) -> bool {
        let path = store::path(context, receipt).with_extension("claude-queue");
        store::read_json::<String>(&path).as_ref() == Some(&self.fingerprint)
    }

    pub(super) fn matches(
        &self,
        record: &SessionRecord,
        receipt: &Receipt,
        claim: &store::Payload,
    ) -> bool {
        record.agent == "claude"
            && record
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.launch_id == receipt.session_incarnation)
            && self.fingerprint == claim.fingerprint
            && self.runtime == runtime_binding(record)
    }
}

fn dispatch_time(
    context: &CliContext,
    receipt: &Receipt,
    file_extension: &str,
    recorded_at: i64,
) -> Option<jiff::Timestamp> {
    // The immutable evidence file was installed before input reached the
    // transport. Its mtime retains the fractional part of the dispatch bound.
    let path = store::path(context, receipt).with_extension(file_extension);
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let timestamp = jiff::Timestamp::try_from(metadata.modified().ok()?).ok()?;
    (metadata.is_file() && timestamp.as_second() >= recorded_at).then_some(timestamp)
}

fn runtime_binding(record: &SessionRecord) -> String {
    store::digest(&(
        &record.id,
        &record.created_at,
        &record.tmux_session,
        record.runtime.as_ref().map(|runtime| {
            (
                &runtime.kind,
                &runtime.launch_id,
                runtime.generation,
                &runtime.tmux_session,
            )
        }),
        record
            .provider_resume
            .as_ref()
            .map(|resume| (&resume.provider, &resume.session_id)),
    ))
}

/// Reserve one provider turn globally before publishing its receipt. A crash
/// between the two writes permits the owner to finish publishing on replay.
pub(super) fn bind_turn(
    context: &CliContext,
    receipt: &Receipt,
    turn: &receipt_transcript::Turn,
) -> Result<bool, CliError> {
    let root = context
        .state_dir
        .join("history")
        .join("claude-prompt-requests");
    std::fs::create_dir_all(&root).map_err(|_| store::evidence_error())?;
    let key = store::digest(&(&turn.conversation, &turn.id));
    let owner = store::digest(&(
        &receipt.session_id,
        &receipt.session_incarnation,
        &receipt.request_id,
    ));
    let path = root.join(key);
    Ok(store::persist_once(&path, &owner)?
        || store::read_json::<String>(&path).as_ref() == Some(&owner))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Native {
    runtime: String,
    fingerprint: String,
    dispatched_at: i64,
    pub(super) client_id: Option<String>,
    pub(super) agy_transcript: Option<crate::provider_history::agy::DispatchTranscript>,
}

pub(crate) fn capture_native(
    context: &CliContext,
    record: &SessionRecord,
    request_id: &str,
    client_id: Option<&str>,
) -> Result<(), CliError> {
    let Some(runtime) = native_binding(record) else {
        return Ok(());
    };
    let launch = record.runtime.as_ref().ok_or_else(store::evidence_error)?;
    let receipt = Receipt::unknown(
        record.id.clone(),
        launch.launch_id.clone(),
        request_id.into(),
    );
    let claim = store::claim_payload(context, &receipt).ok_or_else(store::evidence_error)?;
    let evidence = Native {
        runtime,
        fingerprint: claim.fingerprint,
        dispatched_at: jiff::Timestamp::now().as_second(),
        client_id: client_id.map(str::to_owned),
        agy_transcript: crate::provider_history::agy::DispatchTranscript::capture(record),
    };
    let path = store::path(context, &receipt).with_extension("native-dispatch");
    if store::persist_once(&path, &evidence)? {
        Ok(())
    } else {
        Err(store::evidence_error())
    }
}

impl Native {
    pub(super) fn dispatch_time(
        &self,
        context: &CliContext,
        receipt: &Receipt,
    ) -> Option<jiff::Timestamp> {
        dispatch_time(context, receipt, "native-dispatch", self.dispatched_at)
    }

    pub(super) fn load(
        context: &CliContext,
        receipt: &Receipt,
        record: &SessionRecord,
        claim: &store::Payload,
    ) -> Option<Self> {
        let evidence: Self =
            store::read_json(&store::path(context, receipt).with_extension("native-dispatch"))?;
        (evidence.fingerprint == claim.fingerprint && evidence.runtime == native_binding(record)?)
            .then_some(evidence)
    }
}

fn native_binding(record: &SessionRecord) -> Option<String> {
    if crate::agy::is_ours(record) {
        Some(runtime_binding(record))
    } else {
        reconcile::identity(record)
    }
}
