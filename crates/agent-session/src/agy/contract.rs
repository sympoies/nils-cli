//! Scripted ACP implementation of the structured runtime contract.
use super::{
    send_tests,
    turn_tests::{Harness, harness_with},
};
use crate::structured_runtime::contract_tests::{self, Fake};
use crate::{CliContext, CliError, SessionRecord};
use std::path::Path;

const ID: &str = "agy-contract";
struct Acp(Harness);

impl Fake for Acp {
    const RESTART_REFUSAL: &'static str = "agy-resume-unsupported";
    fn start() -> Self {
        let provider = send_tests::PROVIDER.replace(
            r#"*'"method":"session/prompt"'*)"#,
            r#"*'"method":"session/cancel"'*)
      [ -f exit-on-cancel ] && exit 0
      touch finish
      ;;
    *'"method":"session/prompt"'*)"#,
        );
        let h = harness_with(&provider);
        h.start_idle(ID);
        Self(h)
    }
    fn context(&self) -> &CliContext {
        &self.0.context
    }
    fn record(&self) -> SessionRecord {
        crate::load_session_record(self.context(), ID).unwrap()
    }
    fn tmux(&self) -> &Path {
        &self.0.tmux.0
    }
    fn writes(&self) -> usize {
        std::fs::read_to_string(self.0.root.join("prompts")).map_or(0, |text| text.lines().count())
    }
    fn guarded(&self, key: &str) -> Result<(), CliError> {
        send_tests::send(&self.0, ID, "contract prompt", &["--idempotency-key", key]).map(drop)
    }
    fn withhold_work(&self) {
        self.0.touch("silent-until-finish");
    }
    fn exit_on_interrupt(&self) {
        self.0.touch("exit-on-cancel");
    }
    fn second_bridge(&self) -> Result<(), CliError> {
        // Distinguish the live writer lease from an unrelated launch failure.
        let conversation = self.record().provider_resume.unwrap().session_id;
        pretty_assertions::assert_eq!(
            super::resume::writer_lock(self.context(), &conversation)
                .unwrap_err()
                .code(),
            "agy-resume-writer-live"
        );
        self.0.start_idle_outcome("other-bridge").map(drop)
    }
}

#[test]
fn concurrent_admission_and_interrupt() {
    contract_tests::admission::<Acp>()
}
#[test]
fn uncertain_write_after_idle() {
    contract_tests::uncertain::<Acp>()
}
#[test]
fn binding_and_writer_exclusion() {
    contract_tests::identity::<Acp>()
}
#[test]
fn provider_exit_in_turn() {
    contract_tests::exit::<Acp>()
}
#[test]
fn unsupported_controls() {
    contract_tests::controls::<Acp>()
}
