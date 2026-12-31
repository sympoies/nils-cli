//! Scripted ACP implementation of the structured runtime contract.
use super::{
    send_tests,
    turn_tests::{Harness, harness_with},
};
use crate::structured_runtime::contract_tests::{self, Fake};
use crate::{CliContext, CliError, SessionRecord};
use pretty_assertions::assert_eq;
use std::fs;
use std::path::Path;

const ID: &str = "agy-contract";
struct Acp(Harness);

fn install_login(h: &Harness) {
    crate::write_private_file(
        &h.home()
            .join(".gemini/antigravity-cli/antigravity-oauth-token"),
        br#"{"token":{"access_token":"fixture","expiry":"2099-01-01T00:00:00Z"}}"#,
    )
    .unwrap();
}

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
    fn refuse_after_claim() -> Self {
        let provider = send_tests::PROVIDER
            .replace(
                "Run over stdio",
                "Run over stdio\n  --process-per-session  Separate workers",
            )
            .replace("acp --stdio", "acp --stdio --process-per-session");
        let h = harness_with(&provider);
        install_login(&h);
        h.start_idle(ID);
        // The claimed identity check invokes tmux after preparation and before
        // the bridge checks the login again. Replace the login exactly once.
        let expired = h.home().join("expired");
        crate::write_private_file(
            &expired,
            br#"{"token":{"access_token":"fixture","expiry":"2000-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        let script = fs::read_to_string(&h.tmux.0).unwrap();
        let hook = format!(
            r#"#!/bin/sh
for claim in {session}/send-key-*.json; do
  if [ -f "$claim" ] && [ -f {home}/expired ]; then
    mv {home}/expired {home}/.gemini/antigravity-cli/antigravity-oauth-token
  fi
done
"#,
            session = shell_words::quote(crate::session_dir(&h.context, ID).to_str().unwrap()),
            home = shell_words::quote(h.home().to_str().unwrap())
        );
        super::tests::executable(&h.tmux.0, &script.replace("#!/bin/sh\n", &hook));
        Self(h)
    }
    fn recover(&self) {
        install_login(&self.0);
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
fn retry_after_claimed_refusal() {
    contract_tests::retry_after_refusal::<Acp>()
}

#[test]
fn concurrent_retries_after_claimed_refusal() {
    contract_tests::concurrent_retries::<Acp>()
}

#[test]
fn wake_after_claimed_refusal() {
    use super::wake::{Outcome, attempt};
    use super::wake_tests::{queue_wake, receipt, wake};
    let fake = Acp::refuse_after_claim();
    let candidate = queue_wake(&fake.0, ID);
    assert_eq!(
        attempt(fake.context(), fake.tmux(), &fake.record(), &candidate, 0),
        Outcome::Deferred
    );
    assert_eq!(fake.writes(), 0);
    assert_eq!(receipt(&fake.0)["last_reason_detail"], "agy-login-expired");
    fake.recover();
    let retry = crate::coordination::pending_notifications(fake.context())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(retry.generation, candidate.generation);
    assert_eq!(wake(&fake.0, ID, &retry), Outcome::Submitted);
    assert_eq!(receipt(&fake.0)["state"], "prompt_submitted");
    assert_eq!(fake.writes(), 1);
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
