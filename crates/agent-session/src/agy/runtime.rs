//! The ACP bridge implements the session host contract.
use super::*;
use crate::SessionTerminationFailure;
use crate::restart::LaunchPlan;
use crate::session_mode::Controls;
use crate::structured_runtime::{Runtime, SendPreparation, StructuredRuntime};
use send::Confirmation;
use std::fs::File;

struct Agy;

pub(crate) fn for_record(record: &SessionRecord) -> Option<Runtime> {
    is_ours(record).then_some(&Agy)
}

pub(super) const TURN_CAPABILITIES: crate::structured_runtime::turn::TurnCapabilities =
    crate::structured_runtime::turn::TurnCapabilities {
        provider_started_turns: false,
    };

pub(crate) static BRIDGE: control::Spec = control::Spec {
    prefix: "ag",
    process_key: PROCESS_KEY,
    socket: |_, record| runtime_socket(record),
    valid_conversation: protocol::valid_conversation_id,
    extensions: &[
        shell::CAPABILITY,
        clear::CAPABILITY,
        retire::CAPABILITY,
        crate::structured_runtime::delivery::CAPABILITY,
    ],
    unavailable: "agy-bridge-unavailable",
    no_work: "agy-no-provider-work",
};

impl StructuredRuntime for Agy {
    fn bridge(&self) -> &'static control::Spec {
        &BRIDGE
    }
    fn interrupt_error(&self, refusal: Refusal) -> (&'static str, &'static str) {
        match refusal {
            Refusal::Unsupported => (
                "agy-interrupt-unsupported",
                "this agy runtime has no verified ACP cancellation support",
            ),
            Refusal::Busy => (
                "agy-interrupt-busy",
                "another interrupt already holds the agy turn fence",
            ),
            Refusal::TargetChanged => (
                "agy-interrupt-target-changed",
                "the managed agy runtime or active turn changed before interruption",
            ),
            Refusal::Unavailable => (
                "agy-interrupt-unavailable",
                "agy bridge control or current turn state is unavailable",
            ),
            Refusal::OutcomeUnknown => (
                "agy-interrupt-outcome-unknown",
                "agy did not confirm the targeted turn's terminal outcome",
            ),
        }
    }
    fn transport(&self) -> &'static str {
        "agy_acp"
    }
    fn controls(&self, record: &SessionRecord) -> Controls {
        Controls {
            images: false,
            model_change: false,
            account_switch: false,
            interrupt: true,
            permission_answers: false,
            resume: true,
            restart: false,
            clear: clear::supported(record),
        }
    }

    fn configure(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
        account: Option<&str>,
        plan: &crate::session_record::InitialProviderPlan,
    ) -> Result<(), CliError> {
        configure(context, record, account, plan.agy_load.as_ref())
    }
    fn bridge_args(
        &self,
        command: &mut Command,
        state: &Path,
        record: &SessionRecord,
    ) -> Result<(), CliError> {
        add_bridge_command(command, state, record)
    }
    fn wait_ready(&self, context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError> {
        wait_ready(context, record)
    }
    fn validate_send(
        &self,
        record: &SessionRecord,
        text: Option<&str>,
        keys: &[SpecialKey],
        guards: &crate::send_guard::GuardArgs,
        withheld: bool,
    ) -> Result<(), CliError> {
        refuse_send(record, text, keys, guards, withheld)
    }
    fn unsupported_send(&self) -> CliError {
        send_unsupported()
    }
    fn text_fits(&self, text: &str) -> bool {
        text_fits(text)
    }
    fn readiness(&self, context: &CliContext, record: &SessionRecord) -> Readiness {
        readiness(context, record)
    }
    fn prepare_send(
        &self,
        context: &CliContext,
        record: &SessionRecord,
    ) -> Result<SendPreparation, String> {
        let budget = reload_budget(context, record).map_err(|e| e.code().to_owned())?;
        if budget.is_zero() {
            return Ok(SendPreparation {
                elapsed: Duration::ZERO,
                evidence_budget: budget,
            });
        }
        let started = Instant::now();
        ready_worker(context, record).map_err(|refusal| match refusal {
            SendRefusal::LoginExpired => "agy-login-expired",
            SendRefusal::WorkerUnsettled => "agy-worker-unsettled",
            SendRefusal::Busy => "send-session-not-idle",
            SendRefusal::TargetChanged => "send-identity-mismatch",
            _ => "agy-bridge-unavailable",
        })?;
        Ok(SendPreparation {
            elapsed: started.elapsed(),
            evidence_budget: budget,
        })
    }
    fn send(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        text: &str,
        wait: Duration,
        delivery: Option<&str>,
    ) -> Result<Confirmation, SendRefusal> {
        if !is_ours(record) {
            return Err(SendRefusal::TargetChanged);
        }
        dispatch_prompt(context, record, text, wait, delivery)
    }
    fn interrupt(&self, context: &CliContext, record: &SessionRecord) -> Result<Outcome, Refusal> {
        if !is_ours(record) {
            return Err(Refusal::TargetChanged);
        }
        interrupt(context, record)
    }
    fn unsupported_resume(&self) -> CliError {
        resume_unsupported()
    }
    fn resume_pending(&self, record: &SessionRecord) -> bool {
        resume::pending(record)
    }
    fn resume_plan(&self, record: &SessionRecord) -> Result<LaunchPlan, CliError> {
        resume::launch_plan(record)
    }
    fn guard_writers(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        tmux: &Path,
    ) -> Result<Vec<File>, CliError> {
        resume::guard_writers(context, record, tmux)
    }
    fn configure_resume(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
    ) -> Result<(), CliError> {
        resume::configure_runtime(context, record)
    }
    fn wait_resumed(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
    ) -> Result<(), CliError> {
        resume::wait_resumed(context, record)
    }
    fn require_verified_teardown(&self, record: &SessionRecord) -> Result<(), CliError> {
        require_verified_teardown(record)
    }
    fn verify_stopped(&self, record: &SessionRecord) -> Result<(), SessionTerminationFailure> {
        verify_stopped(record)
    }
    fn cleanup(&self, context: &CliContext, record: &SessionRecord) -> Result<(), CliError> {
        cleanup_runtime_socket(context, record)
    }
}

pub(crate) fn invalid_binding() -> CliError {
    CliError::data(
        "agy-runtime-binding-invalid",
        "agy bridge does not match the managed runtime",
        None,
    )
}

pub(crate) fn invalid_peer() -> CliError {
    CliError::data(
        "agy-bridge-peer-unverified",
        "agy bridge peer could not be verified",
        None,
    )
}

pub(crate) fn unavailable() -> CliError {
    CliError::runtime("agy-bridge-unavailable", "agy bridge is unavailable", None)
}
