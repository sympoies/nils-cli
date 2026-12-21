//! Durable observations tied to the claim and the original paste fence.
use super::*;
use crate::provider_prompt::receipt_transcript;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claude {
    runtime: String,
    fingerprint: String,
    dispatched_at: i64,
    turn: activity::PromptTurnBaseline,
    stranded_attempt: String,
    pub(super) transcript: Option<receipt_transcript::Baseline>,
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
