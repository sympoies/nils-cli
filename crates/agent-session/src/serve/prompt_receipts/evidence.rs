//! Durable observations tied to the claim and the original paste fence.
use super::*;
use crate::provider_prompt::receipt_transcript;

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

/// The one reading of drawn composer rows that the recorded layout allows.
/// Claude replaces nothing, a space, a newline or a mix of them with its own
/// row breaks, so each break takes the whitespace recorded at that position,
/// less the indent the next row still shows. The caller must prove the result
/// against a digest of the prompt: this alone is not ownership.
pub(super) fn drawn_reading(layout: &str, rendered: &str) -> Option<String> {
    let layout: Vec<char> = layout.chars().collect();
    let rows: Vec<&str> = rendered
        .split('\n')
        .map(|row| row.trim_end_matches(' '))
        .collect();
    let mut reading = String::new();
    let mut position = 0;
    for (index, row) in rows.iter().enumerate() {
        // A blank row belongs to the break before the next written row.
        if row.is_empty() && index + 1 < rows.len() {
            continue;
        }
        if index > 0 {
            let hidden = layout
                .get(position..)?
                .iter()
                .take_while(|mark| **mark != '.')
                .count();
            let shown = row.len() - row.trim_start_matches(' ').len();
            let take = hidden.saturating_sub(shown);
            reading.extend(&layout[position..position + take]);
            position += take;
        }
        reading.push_str(row);
        position += row.chars().count();
    }
    Some(reading)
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
