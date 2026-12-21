//! Private claim evidence captured under the final pre-paste session lock.
use super::*;
use crate::provider_prompt::receipt_transcript;

#[derive(Deserialize, Serialize)]
pub(super) struct Claude {
    pub(super) turn: activity::PromptTurnBaseline,
    pub(super) transcript: Option<receipt_transcript::Baseline>,
    runtime: String,
    stranded_attempt: String,
}

fn receipt_key(record: &SessionRecord, request_id: &str) -> Option<Receipt> {
    Some(Receipt::unknown(
        record.id.clone(),
        record.runtime.as_ref()?.launch_id.clone(),
        request_id.to_owned(),
    ))
}

pub(crate) fn capture_claude(
    context: &CliContext,
    record: &SessionRecord,
    request_id: &str,
    stranded: &crate::send::stranded::Record,
) -> Result<(), CliError> {
    let receipt = receipt_key(record, request_id).ok_or_else(store::evidence_error)?;
    let evidence = Claude {
        turn: activity::prompt_turn_baseline(context, record),
        transcript: receipt_transcript::Baseline::capture(record),
        runtime: binding(record),
        stranded_attempt: stranded.attempt_id().to_owned(),
    };
    store::write_evidence(context, &receipt, "claude", &evidence)
}

pub(super) fn claude(
    context: &CliContext,
    receipt: &Receipt,
    record: &SessionRecord,
) -> Option<Claude> {
    if record.agent != "claude" || record.runtime.as_ref()?.launch_id != receipt.session_incarnation
    {
        return None;
    }
    let evidence: Claude = store::read_evidence(context, receipt, "claude")?;
    (evidence.runtime == binding(record)).then_some(evidence)
}

impl Claude {
    pub(super) fn owns_composer(&self, context: &CliContext, record: &SessionRecord) -> bool {
        crate::send::stranded::load(context, record).is_some_and(|retained| {
            retained.active() && retained.attempt_id() == self.stranded_attempt
        })
    }
}

fn binding(record: &SessionRecord) -> String {
    store::digest(&(
        &record.id,
        &record.created_at,
        &record.tmux_session,
        record
            .runtime
            .as_ref()
            .map(|runtime| (&runtime.launch_id, runtime.generation)),
        record
            .provider_resume
            .as_ref()
            .map(|resume| (&resume.provider, &resume.session_id)),
    ))
}

pub(super) fn mailbox_key(generation: u64) -> String {
    format!("mailbox/{generation}")
}

pub(crate) fn capture_mailbox(
    context: &CliContext,
    record: &SessionRecord,
    candidate: &crate::coordination::NotificationCandidate,
    stranded: &crate::send::stranded::Record,
    text: &str,
) -> Result<(), CliError> {
    let key = mailbox_key(candidate.generation);
    let receipt = receipt_key(record, &key).ok_or_else(store::evidence_error)?;
    match store::claim(context, receipt, &store::Payload::new(text, true, None))? {
        store::ClaimResult::New(_) => capture_claude(context, record, &key, stranded),
        store::ClaimResult::Existing(_) => Err(store::evidence_error()),
    }
}

pub(crate) fn remember_queue(
    context: &CliContext,
    record: &SessionRecord,
    key: &str,
) -> Result<(), CliError> {
    let receipt = receipt_key(record, key).ok_or_else(store::evidence_error)?;
    store::write_evidence(context, &receipt, "queue-sighting", &true)
}
