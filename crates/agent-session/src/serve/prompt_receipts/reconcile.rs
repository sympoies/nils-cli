//! Confirm already consumed requests using request-bound provider evidence.
use super::*;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct NativeProof {
    version: u8,
    identity: String,
    pub(super) turn_id: String,
    pub(super) fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) history_session_id: Option<String>,
}

/// ACP `session/prompt` carries no client message id, so an agy delivery is
/// bound by its whole-turn text and how many identical user turns the
/// conversation already held when the claim dispatched.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct AgyBaseline {
    conversation: String,
    matches_before: usize,
}

impl AgyBaseline {
    /// Read before dispatch; `None` leaves any unknown outcome unreconcilable.
    pub(super) fn capture(context: &CliContext, receipt: &Receipt) -> Option<Self> {
        let claimed = store::claim_payload(context, receipt)?;
        if claimed.is_shell() {
            return None;
        }
        let record = load_session_record(context, &receipt.session_id).ok()?;
        crate::structured_runtime::for_record(&record)?;
        let (conversation, matches_before) =
            crate::provider_history::agy::matching_user_turns(&record, |text| {
                [true, false]
                    .into_iter()
                    .any(|require_idle| claimed.matches(text, require_idle))
            })?;
        Some(Self {
            conversation,
            matches_before,
        })
    }
}

pub(super) fn identity(record: &SessionRecord) -> Option<String> {
    if !codex_app_server::runtime_is_supported(record) {
        return None;
    }
    let runtime = record.runtime.as_ref()?;
    let provider = record.provider_resume.as_ref()?;
    let binding = match crate::codex_account::binding_snapshot(record) {
        crate::codex_account::BindingSnapshot::Unbound => json!(["unbound"]),
        crate::codex_account::BindingSnapshot::Bound { account, revision } => {
            json!(["bound", account, revision])
        }
        crate::codex_account::BindingSnapshot::Blocked => return None,
    };
    Some(store::digest(&(
        &record.id,
        &record.agent,
        &record.created_at,
        &record.tmux_session,
        &runtime.kind,
        runtime.generation,
        &runtime.launch_id,
        &runtime.tmux_session,
        &provider.provider,
        &provider.session_id,
        binding,
        codex_app_server::socket_path(record),
        codex_app_server::thread_attached_path(record),
    )))
}

impl NativeProof {
    pub(super) fn new(record: &SessionRecord, turn_id: &str, fingerprint: &str) -> Option<Self> {
        Some(Self {
            version: 1,
            identity: identity(record)?,
            turn_id: turn_id.into(),
            fingerprint: fingerprint.into(),
            history_session_id: record
                .provider_resume
                .as_ref()
                .filter(|resume| resume.provider == "codex")
                .map(|resume| resume.session_id.clone()),
        })
    }

    fn matches(&self, record: &SessionRecord, receipt: &Receipt) -> bool {
        self.version == 1
            && record.id == receipt.session_id
            && record
                .runtime
                .as_ref()
                .is_some_and(|r| r.launch_id == receipt.session_incarnation)
            && identity(record).as_ref() == Some(&self.identity)
    }
}

pub(super) async fn attempt(context: &CliContext, result: ResultRecord) -> ResultRecord {
    if result.receipt.outcome != Outcome::Unknown {
        return result;
    }
    let original = result.clone();
    let context = context.clone();
    tokio::task::spawn_blocking(move || {
        if store::claim_payload(&context, &result.receipt).is_some_and(|claim| claim.is_shell()) {
            result
        } else if result.agy_baseline.is_some() {
            confirm_agy_history(&context, result)
        } else if result.native_confirmation.is_some() {
            confirm(&context, result)
        } else if let Some(evidence) = evidence::Claude::load(&context, &result.receipt) {
            confirm_by_transcript(&context, result, evidence)
        } else {
            confirm_by_client_id(&context, result)
        }
    })
    .await
    .unwrap_or(original)
}

/// A lost acknowledgement leaves no private proof. The accepted input is still
/// found by the id its dispatch carried, and only with the exact claimed text.
/// Absence proves nothing: the result stays unknown and nothing is dispatched.
fn confirm_by_client_id(context: &CliContext, original: ResultRecord) -> ResultRecord {
    let confirmed = || -> Option<ResultRecord> {
        let receipt = &original.receipt;
        let claimed = store::claim_payload(context, receipt)?;
        let deadline = Instant::now() + crate::send_submit::HOLD_BUDGET;
        let lock = crate::acquire_session_record_lock_timed(
            context,
            &receipt.session_id,
            deadline.saturating_duration_since(Instant::now()),
        )
        .ok()?;
        let record = load_session_record(context, &receipt.session_id).ok()?;
        let launch_matches = |record: &SessionRecord| {
            record
                .runtime
                .as_ref()
                .is_some_and(|r| r.launch_id == receipt.session_incarnation)
        };
        let before = identity(&record).filter(|_| launch_matches(&record))?;
        // The id embeds the identity current now. If the account, runtime or
        // thread changed since dispatch, this computes a different id and the
        // original row is never matched.
        let client_id = super::client_message::id(&before, &receipt.request_id);
        let _account = codex_app_server::acquire_account_mutation_gate(context, &record.id).ok()?;
        crate::codex_account::ensure_proxy_input_allowed(&record).ok()?;
        let mut client = codex_app_server::guarded::Client::connect(&record, deadline).ok()?;
        // Provider ingress may need the record lock to hydrate the accepted input.
        drop(lock);
        let turn_id = client.find_client_input(&client_id, |text| {
            [true, false]
                .into_iter()
                .any(|require_idle| claimed.matches(text, require_idle))
        })?;
        let _lock = crate::acquire_session_record_lock_timed(
            context,
            &record.id,
            deadline.saturating_duration_since(Instant::now()),
        )
        .ok()?;
        let current = load_session_record(context, &record.id).ok()?;
        if !launch_matches(&current) || identity(&current).as_ref() != Some(&before) {
            return None;
        }
        let history_session_id = current
            .provider_resume
            .as_ref()
            .filter(|resume| resume.provider == "codex")
            .map(|resume| resume.session_id.clone());
        store::publish_confirmed_by_client_id(context, &original, turn_id, history_session_id)
            .ok()
            .flatten()
    };
    confirmed().unwrap_or(original)
}

/// Exactly one new whole user turn with the claimed text since the baseline.
/// A partial turn, no new turn or several identical ones prove nothing.
fn confirm_agy_history(context: &CliContext, original: ResultRecord) -> ResultRecord {
    let confirmed = || -> Option<ResultRecord> {
        let baseline = original.agy_baseline.as_ref()?;
        let receipt = &original.receipt;
        let claimed = store::claim_payload(context, receipt)?;
        let record = {
            let _lock = crate::acquire_session_record_lock_timed(
                context,
                &receipt.session_id,
                crate::send_submit::HOLD_BUDGET,
            )
            .ok()?;
            load_session_record(context, &receipt.session_id).ok()?
        };
        record
            .runtime
            .as_ref()
            .is_some_and(|r| r.launch_id == receipt.session_incarnation)
            .then_some(())?;
        let (conversation, matches) =
            crate::provider_history::agy::matching_user_turns(&record, |text| {
                [true, false]
                    .into_iter()
                    .any(|require_idle| claimed.matches(text, require_idle))
            })?;
        (conversation == baseline.conversation && matches == baseline.matches_before + 1)
            .then_some(())?;
        store::publish_confirmed_by_history(context, &original)
            .ok()
            .flatten()
    };
    confirmed().unwrap_or(original)
}

fn confirm(context: &CliContext, original: ResultRecord) -> ResultRecord {
    let confirmed = || -> Option<ResultRecord> {
        let proof = original.native_confirmation.as_ref()?;
        // A private proof must still belong to this exact durable claim/result.
        let claimed = store::claim_payload(context, &original.receipt)?;
        if !store::confirmation_is_current(context, &original) {
            return None;
        }
        let deadline = Instant::now() + crate::send_submit::HOLD_BUDGET;
        let lock = crate::acquire_session_record_lock_timed(
            context,
            &original.receipt.session_id,
            deadline.saturating_duration_since(Instant::now()),
        )
        .ok()?;
        let record = load_session_record(context, &original.receipt.session_id).ok()?;
        if !proof.matches(&record, &original.receipt) {
            return None;
        }
        let _account = codex_app_server::acquire_account_mutation_gate(context, &record.id).ok()?;
        crate::codex_account::ensure_proxy_input_allowed(&record).ok()?;
        let mut client = codex_app_server::guarded::Client::connect(&record, deadline).ok()?;
        // Provider ingress may need the record lock to hydrate the accepted input.
        drop(lock);
        if !client.confirms_input(&proof.turn_id, |text| claimed.matches(text, true)) {
            return None;
        }
        let _lock = crate::acquire_session_record_lock_timed(
            context,
            &record.id,
            deadline.saturating_duration_since(Instant::now()),
        )
        .ok()?;
        let current = load_session_record(context, &record.id).ok()?;
        if !proof.matches(&current, &original.receipt) {
            return None;
        }
        // Account gate and final identity lock cover durable publication as well.
        store::publish_confirmed(context, &original).ok().flatten()
    };
    confirmed().unwrap_or(original)
}

/// Shell input starts no model turn. Use the same locked reconciliation as
/// lookup and settlement while waiting, without holding the lock across polls.
pub(in crate::serve) async fn wait_for_shell_input(
    context: &CliContext,
    session: &str,
    incarnation: &str,
    key: &str,
    wait: Duration,
) -> bool {
    let receipt = Receipt::unknown(session.into(), incarnation.into(), key.into());
    let deadline = Instant::now() + wait;
    loop {
        let result = attempt(context, ResultRecord::unknown(receipt.clone())).await;
        if result.receipt.outcome != Outcome::Unknown || Instant::now() >= deadline {
            return result.receipt.delivery_proof == Some(DeliveryProof::TranscriptMatch);
        }
        tokio::time::sleep(CLAUDE_STRUCTURED_PROMPT_ACK_POLL_INTERVAL).await;
    }
}

fn confirm_by_transcript(
    context: &CliContext,
    original: ResultRecord,
    evidence: evidence::Claude,
) -> ResultRecord {
    let confirmed = || -> Option<ResultRecord> {
        let receipt = &original.receipt;
        let _lock = crate::acquire_session_record_lock_timed(
            context,
            &receipt.session_id,
            crate::send_submit::HOLD_BUDGET,
        )
        .ok()?;
        let current = store::lookup(context, receipt).ok()??;
        if current.receipt.outcome != Outcome::Unknown {
            return Some(current);
        }
        let record = load_session_record(context, &receipt.session_id).ok()?;
        let claim = store::claim_payload(context, receipt)?;
        evidence.matches(&record, receipt, &claim).then_some(())?;
        let observed = evidence.observe(context, receipt, &record, |text| {
            claim.matches(text, false) || claim.matches(text, true)
        });
        evidence
            .confirm_observation(context, &record, &current, observed.as_ref())
            .ok()?
    };
    confirmed().unwrap_or(original)
}
