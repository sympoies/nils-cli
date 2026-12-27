//! `rebind` after a managed clear that timed out (#5348).
use super::*;
use crate::{
    provider_continuity::{self, tests::relay_accepts},
    restart::test_control::{self, Phase},
};
use pretty_assertions::assert_eq;

struct Session {
    tmp: tempfile::TempDir,
    context: CliContext,
    id: String,
    tmux: std::path::PathBuf,
}

impl Session {
    /// A session whose chain already has the link from `old-conversation` to `second`.
    fn linked() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record, tmux) = tests::fixture(&tmp, AgentKind::Claude);
        let session = Self {
            tmp,
            context,
            id: record.id,
            tmux,
        };
        session.clear_hook("second");
        session
    }

    fn record(&self) -> SessionRecord {
        load_session_record(&self.context, &self.id).unwrap()
    }

    fn clear_hook(&self, conversation: &str) {
        let launch = self.record().runtime.unwrap().launch_id;
        observe_clear_hook(&self.context, &self.id, &launch, conversation).unwrap();
    }

    fn run(&self, timeout: u64, request: Operation) -> Result<ResultView, CliError> {
        let args = ConversationArgs {
            id: self.id.clone(),
            expect_idle: true,
            timeout,
            tmux_bin: Some(self.tmux.clone()),
            format: crate::OutputFormat::Json,
        };
        operation(&self.context, args, request)
    }

    fn timed_out_clear(&self) {
        let err = self
            .run(0, Operation::Clear(ClearOptions::default()))
            .unwrap_err();
        assert_eq!(err.code(), "conversation-clear-unconfirmed");
    }

    fn confirmed_clear(&self, conversation: &'static str) {
        let _events = test_control::install_events(self.tmp.path());
        let id = self.id.clone();
        let _observer = test_control::on(
            &self.context,
            Phase::ClearSubmitted,
            "",
            move |context, launch| observe_clear_hook(context, &id, launch, conversation).unwrap(),
        );
        self.run(5, Operation::Clear(ClearOptions::default()))
            .unwrap();
    }

    /// The provider switched, but the hook helper stopped before it changed the record.
    fn rebind_to(&self, conversation: &str) {
        retain_observation(&self.context, &self.record(), conversation).unwrap();
        self.run(1, Operation::Rebind).unwrap();
        assert_eq!(
            self.record().provider_resume.unwrap().session_id,
            conversation
        );
    }

    fn edit_receipt(&self, field: &str, value: serde_json::Value) {
        let dir = session_dir(&self.context, &self.id).join("clear-receipts");
        let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let mut receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        receipt[field] = value;
        write_private_file(&path, &serde_json::to_vec(&receipt).unwrap()).unwrap();
    }

    fn chain(&self) -> Vec<String> {
        let record = self.record();
        let Some(proof) = provider_continuity::projection(&record, "running") else {
            return Vec::new();
        };
        assert!(relay_accepts(&record));
        let proof = serde_json::to_value(proof).unwrap();
        let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
        proof["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|link| {
                [
                    &link["kind"],
                    &link["from_conversation"],
                    &link["to_conversation"],
                ]
                .map(text)
                .join(" ")
            })
            .collect()
    }
}

#[test]
fn rebind_after_a_timed_out_clear_extends_the_chain() {
    let session = Session::linked();
    session.timed_out_clear();
    session.rebind_to("third");
    let mut chain = vec!["clear old-conversation second", "clear second third"];
    assert_eq!(session.chain(), chain);

    session.confirmed_clear("fourth");
    chain.push("clear third fourth");
    assert_eq!(session.chain(), chain);
}

#[test]
fn a_late_clear_hook_after_the_timeout_keeps_one_chain() {
    let session = Session::linked();
    session.timed_out_clear();
    session.clear_hook("third");
    session.confirmed_clear("fourth");
    assert_eq!(
        session.chain(),
        [
            "clear old-conversation second",
            "clear second third",
            "clear third fourth"
        ]
    );
}

#[test]
fn rebind_records_no_link_without_proof_of_a_submitted_clear() {
    for (field, value) in [
        ("session_incarnation", json!("another-runtime")),
        ("old_provider_session_id", json!("another-conversation")),
        ("outcome", json!("completed")),
    ] {
        let session = Session::linked();
        session.timed_out_clear();
        session.edit_receipt(field, value);
        session.rebind_to("third");
        assert!(session.chain().is_empty(), "{field}");
    }

    let refused = Session::linked();
    let activity = session_dir(&refused.context, &refused.id).join("activity.json");
    let idle = fs::read(&activity).unwrap();
    let mut working: serde_json::Value = serde_json::from_slice(&idle).unwrap();
    working["state"]["phase"] = json!("working");
    write_private_file(&activity, &serde_json::to_vec(&working).unwrap()).unwrap();
    let err = refused
        .run(0, Operation::Clear(ClearOptions::default()))
        .unwrap_err();
    assert_eq!(err.code(), "conversation-session-not-idle");
    write_private_file(&activity, &idle).unwrap();
    refused.rebind_to("third");
    assert!(refused.chain().is_empty());
}

#[test]
fn a_receipt_from_an_earlier_visit_of_the_conversation_proves_nothing() {
    let session = Session::linked();
    session.timed_out_clear();
    session.clear_hook("third");
    session.clear_hook("second");
    session.rebind_to("fourth");
    assert!(session.chain().is_empty());
}
