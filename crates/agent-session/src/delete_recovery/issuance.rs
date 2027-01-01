//! Recovery is scoped to the two guarded CLI paths. The conversation guard
//! outlives the record lock and the registry replacement.
use super::*;
use crate::cli::resume_move::{Refusal, source_fence};
use crate::start_resume::deleted_codex::{self, Moment, Staged};

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub(super) enum Outcome {
    Published,
    Unavailable { reason: Reason },
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Reason {
    NeverLaunched,
    AccountTransition,
    BindingUnavailable,
    ConversationUnavailable,
    MoveSourceFenced,
    MoveDestinationReserved,
    RuntimeUnverified,
    BootUnavailable,
    BrokerUnverified,
    HistoryUnavailable,
    PublicationFailed,
}

#[derive(PartialEq)]
struct Binding<'a> {
    conversation: &'a str,
    account: String,
    revision: u64,
}

fn candidate(record: &SessionRecord) -> Result<Binding<'_>, Reason> {
    if runtime_is_proven_never_launched(record) {
        return Err(Reason::NeverLaunched);
    }
    if !matches!(
        codex_account::next_transition_state(record),
        codex_account::NextTransitionState::Absent
    ) {
        return Err(Reason::AccountTransition);
    }
    let (account, revision) =
        codex_account::resume_source_binding(record).map_err(|_| Reason::BindingUnavailable)?;
    if !runtime_environment::provider_facts::account_applicable(record) {
        return Err(Reason::BindingUnavailable);
    }
    let (resume, agent) =
        validate_resume_metadata(record).map_err(|_| Reason::ConversationUnavailable)?;
    if agent != AgentKind::Codex || !deleted_codex::uuid(&resume.session_id) {
        return Err(Reason::ConversationUnavailable);
    }
    Ok(Binding {
        conversation: &resume.session_id,
        account,
        revision,
    })
}

pub(super) struct Guard<'a> {
    observed: &'a SessionRecord,
    binding: Option<Binding<'a>>,
    _conversation: Option<fs::File>,
    excluded: Option<Reason>,
}

pub(super) fn lock<'a>(
    context: &CliContext,
    observed: &'a SessionRecord,
) -> Result<Guard<'a>, CliError> {
    let mut guard = Guard {
        observed,
        binding: None,
        _conversation: None,
        excluded: None,
    };
    if observed.agent == "codex"
        && let Ok(binding) = candidate(observed)
    {
        let id = binding.conversation;
        guard.binding = Some(binding);
        match start_resume::raw_conversation_lock(context, AgentKind::Codex, id) {
            Ok(lock) => {
                guard._conversation = Some(lock);
                if let Err(error) = source_fence::ensure_unfenced(context, AgentKind::Codex, id) {
                    if error.code() != Refusal::SourceFenced.code() {
                        return Err(error);
                    }
                    guard.excluded = Some(Reason::MoveSourceFenced);
                }
            }
            // An incoming reservation excludes issuance. Creating a writer
            // lock file here would also block the destination's admission.
            Err(error) if error.code() == "resume-move-destination-reserved" => {
                guard.excluded = Some(Reason::MoveDestinationReserved);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(guard)
}

pub(super) enum Prepared {
    Other,
    Unavailable(Reason),
    Staged(Staged),
}

impl Guard<'_> {
    pub(super) fn recheck(&self, record: &SessionRecord) -> Result<(), CliError> {
        if record.agent == "codex"
            && let Ok(binding) = candidate(record)
            && self.binding.as_ref() != Some(&binding)
        {
            return Err(CliError::runtime(
                "session-runtime-changed",
                "session binding changed before conditional delete",
                Some(json!({"retryable":true})),
            ));
        }
        Ok(())
    }

    pub(super) fn prepare_idle(
        &self,
        context: &CliContext,
        before: &SessionRecord,
        after: &SessionRecord,
        tmux: &Path,
    ) -> Result<Prepared, CliError> {
        if before.agent != "codex" {
            return Ok(Prepared::Other);
        }
        if let Err(reason) = candidate(before) {
            return Ok(Prepared::Unavailable(reason));
        }
        if let Some(reason) = self.excluded {
            return Ok(Prepared::Unavailable(reason));
        }
        if !matches!(persisted_tmux_termination_state(after), Ok(None)) {
            return Err(conditional_status_unknown(after));
        }
        // Teardown can clear verified prior boundaries or enrich the launch
        // identity with pinned members. Verify both snapshots after exit and
        // retain the broker's exact launch identity for a stopped retry.
        let mut proof = after.clone();
        let Ok(Some(original)) = persisted_tmux_runtime_identity(before) else {
            return Ok(Prepared::Unavailable(Reason::RuntimeUnverified));
        };
        let Ok(Some(final_identity)) = persisted_tmux_runtime_identity(after) else {
            return Ok(Prepared::Unavailable(Reason::RuntimeUnverified));
        };
        if !original.same_runtime_target(&final_identity)
            || !original.same_process_identity(&final_identity)
        {
            return Ok(Prepared::Unavailable(Reason::RuntimeUnverified));
        }
        let Ok(mut prior) = persisted_prior_tmux_runtime_identities(before) else {
            return Ok(Prepared::Unavailable(Reason::RuntimeUnverified));
        };
        for identity in persisted_prior_tmux_runtime_identities(after)
            .map_err(|_| conditional_status_unknown(after))?
            .into_iter()
            .chain([final_identity])
        {
            if identity != original && !prior.contains(&identity) {
                prior.push(identity);
            }
        }
        persist_tmux_runtime_identities(&mut proof, &original, &prior)
            .map_err(|_| conditional_status_unknown(after))?;
        let launch = before
            .runtime
            .as_ref()
            .ok_or_else(|| conditional_status_unknown(before))?;
        let stopped = stopped::observe_stopped_runtime(context, &proof, &launch.launch_id, tmux)?;
        self.prepare(context, &proof, stopped, proof.extra != after.extra)
    }

    pub(super) fn prepare(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        stopped: Option<stopped::VerifiedStoppedRuntime>,
        restore_boundaries: bool,
    ) -> Result<Prepared, CliError> {
        if record.agent != "codex" {
            return Ok(Prepared::Other);
        }
        let id = match candidate(record) {
            Ok(binding) => binding.conversation,
            Err(reason) => return Ok(Prepared::Unavailable(reason)),
        };
        self.recheck(record)?;
        if let Some(reason) = self.excluded {
            return Ok(Prepared::Unavailable(reason));
        }
        let Some(stopped) = stopped else {
            return Ok(Prepared::Unavailable(Reason::RuntimeUnverified));
        };
        if auth_incident::recovery::ensure_input_allowed(context, record).is_err() {
            return Ok(Prepared::Unavailable(Reason::BindingUnavailable));
        }
        let broker = coordination::auth_effects::check_resume_source(context, record, |broker| {
            let proof = coordination_runtime_evidence(context, record)?;
            if broker.session_id != record.id
                || broker.runtime_identity.as_ref() != Some(&proof.identity)
                || broker.runtime_identity_digest != proof.identity_digest
            {
                return Err(deleted_codex::unknown());
            }
            Ok(())
        });
        if broker.is_err() {
            return Ok(Prepared::Unavailable(Reason::BrokerUnverified));
        }
        let Some(rollout) = deleted_codex::Rollout::capture(record, id) else {
            return Ok(Prepared::Unavailable(Reason::HistoryUnavailable));
        };
        let moment = Moment::current();
        if moment.boot.is_none() {
            return Ok(Prepared::Unavailable(Reason::BootUnavailable));
        }
        if restore_boundaries {
            write_session_record(context, record).map_err(|_| stage_error())?;
        }
        deleted_codex::stage(context, record, stopped, rollout, &moment)
            .map(Prepared::Staged)
            .map_err(|_| stage_error())
    }

    // A DeleteResult is returned only after commit_session_delete has revoked
    // the capability and successfully renamed the session directory.
    pub(super) fn finish(
        &self,
        context: &CliContext,
        prepared: Prepared,
        deleted: &mut DeleteResult,
    ) {
        deleted.recovery = Some(match prepared {
            Prepared::Other => return,
            Prepared::Unavailable(reason) => Outcome::Unavailable { reason },
            Prepared::Staged(staged) => {
                let closed = coordination::auth_effects::check_resume_source(
                    context,
                    self.observed,
                    |broker| {
                        if broker.state == "stopped" && broker.capability_digest.is_empty() {
                            Ok(())
                        } else {
                            Err(deleted_codex::unknown())
                        }
                    },
                );
                if closed.is_ok()
                    && coordination::deleted_codex::publish(context, staged, &Moment::current())
                        .is_ok()
                {
                    Outcome::Published
                } else {
                    Outcome::Unavailable {
                        reason: Reason::PublicationFailed,
                    }
                }
            }
        });
    }
}

fn stage_error() -> CliError {
    CliError::runtime(
        "delete-recovery-stage-failed",
        "runtime stopped but recovery evidence could not be saved. The record was retained. Retry with --if-stopped",
        Some(json!({"retryable":true,"runtime_stopped":true,"deleted":false})),
    )
}
