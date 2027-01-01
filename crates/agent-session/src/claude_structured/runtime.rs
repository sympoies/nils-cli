use super::{BRIDGE, CAPTURE, Error, control, is_ours, launch, read_only};
use crate::structured_runtime::{SendPreparation, StructuredRuntime, send, turn::*};
use crate::{CliContext, CliError, SessionRecord, SessionTerminationFailure, SpecialKey};
use std::{fs::File, path::Path, process::Command, time::Duration};

pub(super) struct Claude;

impl StructuredRuntime for Claude {
    fn bridge(&self) -> &'static control::Spec {
        &BRIDGE
    }
    fn transport(&self) -> &'static str {
        "claude_stream_json"
    }
    fn controls(&self, _: &SessionRecord) -> crate::session_mode::Controls {
        crate::session_mode::Controls {
            images: false,
            model_change: false,
            account_switch: false,
            permission_answers: false,
            interrupt: true,
            resume: false,
            restart: false,
            clear: false,
        }
    }
    fn configure(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
        _: Option<&str>,
        _: &crate::session_record::InitialProviderPlan,
    ) -> Result<(), CliError> {
        if !is_ours(record)
            || record.mode != "interactive"
            || !record.agent_args.is_empty()
            || crate::session_agent_profile(record).is_some()
        {
            return Err(Error::Unsupported.cli());
        }
        if std::env::var_os("ANTHROPIC_BASE_URL").is_some() {
            return Err(Error::Billing.cli());
        }
        let resume = record
            .provider_resume
            .as_mut()
            .filter(|r| r.provider == record.agent && (BRIDGE.valid_conversation)(&r.session_id))
            .ok_or_else(|| Error::Binding.cli())?;
        resume.capture_method = CAPTURE.into();
        resume.resume_args.clear();
        launch::socket(context, record)?;
        Ok(())
    }
    fn bridge_args(
        &self,
        cmd: &mut Command,
        state: &Path,
        record: &SessionRecord,
    ) -> Result<(), CliError> {
        if !is_ours(record) {
            return Err(Error::Binding.cli());
        }
        cmd.arg(crate::current_runtime_helper().map_err(|_| Error::Unavailable.cli())?)
            .arg("--state-dir")
            .arg(state)
            .args(["claude-structured-bridge", "--id", &record.id]);
        Ok(())
    }
    fn wait_ready(&self, context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError> {
        launch::wait_ready(context, record).map_err(Error::cli)
    }
    fn validate_send(
        &self,
        record: &SessionRecord,
        text: Option<&str>,
        keys: &[SpecialKey],
        guards: &crate::send_guard::GuardArgs,
        withheld: bool,
    ) -> Result<(), CliError> {
        if !is_ours(record)
            || keys != [SpecialKey::Enter]
            || !crate::carries_literal_text(text)
            || !guards.require_idle
            || !guards.require_empty_composer
        {
            return Err(read_only());
        }
        if withheld
            || guards.notice_envelope
            || guards.expected_idle_ready_boundary.is_some()
            || !text.is_some_and(|s| self.text_fits(s) && !s.trim_start().starts_with('/'))
        {
            return Err(self.unsupported_send());
        }
        Ok(())
    }
    fn unsupported_send(&self) -> CliError {
        Error::Unsupported.cli()
    }
    fn text_fits(&self, text: &str) -> bool {
        send::text_fits(text)
    }
    fn readiness(&self, c: &CliContext, r: &SessionRecord) -> Readiness {
        if is_ours(r) {
            send::readiness(c, r)
        } else {
            Readiness::Unobservable
        }
    }
    fn prepare_send(&self, _: &CliContext, _: &SessionRecord) -> Result<SendPreparation, String> {
        Ok(SendPreparation {
            elapsed: Duration::ZERO,
            evidence_budget: Duration::ZERO,
        })
    }
    fn send(
        &self,
        c: &CliContext,
        r: &SessionRecord,
        text: &str,
        wait: Duration,
        delivery: Option<&str>,
    ) -> Result<Confirmation, SendRefusal> {
        if !is_ours(r) {
            return Err(SendRefusal::TargetChanged);
        }
        send::dispatch(c, r, text, wait, delivery)
    }
    fn interrupt(&self, c: &CliContext, r: &SessionRecord) -> Result<Outcome, Refusal> {
        if !is_ours(r) {
            return Err(Refusal::TargetChanged);
        }
        control::interrupt(c, r)
    }
    fn interrupt_error(&self, error: Refusal) -> (&'static str, &'static str) {
        match error {
            Refusal::Busy => (
                "claude-structured-interrupt-busy",
                "An interrupt is already pending",
            ),
            Refusal::TargetChanged => (
                "claude-structured-interrupt-target-changed",
                "The target runtime changed",
            ),
            Refusal::Unavailable => (BRIDGE.unavailable, "Claude bridge is unavailable"),
            Refusal::OutcomeUnknown => (
                "claude-structured-interrupt-outcome-unknown",
                "Claude did not confirm the turn outcome",
            ),
            Refusal::Unsupported => (
                "claude-structured-unsupported",
                "This operation is unavailable",
            ),
        }
    }
    fn unsupported_resume(&self) -> CliError {
        Error::Unsupported.cli()
    }
    fn resume_pending(&self, _: &SessionRecord) -> bool {
        false
    }
    fn resume_plan(&self, _: &SessionRecord) -> Result<crate::restart::LaunchPlan, CliError> {
        Err(self.unsupported_resume())
    }
    fn guard_writers(
        &self,
        _: &CliContext,
        _: &SessionRecord,
        _: &Path,
    ) -> Result<Vec<File>, CliError> {
        Err(self.unsupported_resume())
    }
    fn configure_resume(&self, _: &CliContext, _: &mut SessionRecord) -> Result<(), CliError> {
        Err(self.unsupported_resume())
    }
    fn wait_resumed(&self, _: &CliContext, _: &mut SessionRecord) -> Result<(), CliError> {
        Err(self.unsupported_resume())
    }
    fn require_verified_teardown(&self, _: &SessionRecord) -> Result<(), CliError> {
        Err(Error::Teardown.cli())
    }
    fn verify_stopped(&self, r: &SessionRecord) -> Result<(), SessionTerminationFailure> {
        control::verify_stopped(r)
    }
    fn cleanup(&self, c: &CliContext, r: &SessionRecord) -> Result<(), CliError> {
        control::remove_socket(c, r, &launch::socket(c, r)?).map_err(|_| Error::Unavailable.cli())
    }
}
