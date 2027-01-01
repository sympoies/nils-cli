//! Operations used by session lifecycle, guarded delivery and the daemon.
use std::fs::File;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::turn::{Confirmation, Outcome, Readiness, Refusal, SendRefusal};
use crate::restart::LaunchPlan;
use crate::session_mode::Controls;
use crate::{CliContext, CliError, SessionRecord, SessionTerminationFailure};

pub(crate) type Runtime = &'static dyn StructuredRuntime;

pub(crate) fn for_record(record: &SessionRecord) -> Option<Runtime> {
    crate::agy::runtime::for_record(record).or_else(|| crate::claude_structured::for_record(record))
}

/// Bind a fresh launch once. A failed configuration leaves no session.
pub(crate) fn configure(
    context: &CliContext,
    created: &mut crate::CreatedRecord,
    account: Option<&str>,
    plan: &crate::session_record::InitialProviderPlan,
) -> Result<Option<Runtime>, CliError> {
    let runtime = for_record(&created.record);
    if let Some(runtime) = runtime
        && let Err(error) = runtime.configure(context, &mut created.record, account, plan)
    {
        crate::cleanup_created_record(context, created);
        return Err(error);
    }
    Ok(runtime)
}

/// Time already spent preparing the writer, and the additional provider
/// evidence window required by that preparation.
pub(crate) struct SendPreparation {
    pub(crate) elapsed: Duration,
    pub(crate) evidence_budget: Duration,
}

/// The adapter is stateless. Every operation rechecks the supplied record
/// at its existing fence, including after taking a lock or replacing a worker.
pub(crate) trait StructuredRuntime: Sync {
    fn bridge(&self) -> &'static super::control::Spec;
    fn interrupt_error(&self, refusal: Refusal) -> (&'static str, &'static str);
    fn transport(&self) -> &'static str;
    fn controls(&self, record: &SessionRecord) -> Controls;
    fn configure(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
        account: Option<&str>,
        plan: &crate::session_record::InitialProviderPlan,
    ) -> Result<(), CliError>;
    fn bridge_args(
        &self,
        command: &mut Command,
        state: &Path,
        record: &SessionRecord,
    ) -> Result<(), CliError>;
    fn wait_ready(&self, context: &CliContext, record: &mut SessionRecord) -> Result<(), CliError>;
    fn validate_send(
        &self,
        record: &SessionRecord,
        text: Option<&str>,
        keys: &[crate::SpecialKey],
        guards: &crate::send_guard::GuardArgs,
        withheld: bool,
    ) -> Result<(), CliError>;
    fn unsupported_send(&self) -> CliError;
    fn text_fits(&self, text: &str) -> bool;
    fn readiness(&self, context: &CliContext, record: &SessionRecord) -> Readiness;
    fn prepare_send(
        &self,
        context: &CliContext,
        record: &SessionRecord,
    ) -> Result<SendPreparation, String>;
    fn send(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        text: &str,
        wait: Duration,
        delivery: Option<&str>,
    ) -> Result<Confirmation, SendRefusal>;
    fn interrupt(&self, context: &CliContext, record: &SessionRecord) -> Result<Outcome, Refusal>;
    fn unsupported_resume(&self) -> CliError;
    fn resume_pending(&self, record: &SessionRecord) -> bool;
    fn resume_plan(&self, record: &SessionRecord) -> Result<LaunchPlan, CliError>;
    fn guard_writers(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        tmux: &Path,
    ) -> Result<Vec<File>, CliError>;
    fn configure_resume(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
    ) -> Result<(), CliError>;
    fn wait_resumed(
        &self,
        context: &CliContext,
        record: &mut SessionRecord,
    ) -> Result<(), CliError>;
    fn require_verified_teardown(&self, record: &SessionRecord) -> Result<(), CliError>;
    fn verify_stopped(&self, record: &SessionRecord) -> Result<(), SessionTerminationFailure>;
    fn cleanup(&self, context: &CliContext, record: &SessionRecord) -> Result<(), CliError>;
}
