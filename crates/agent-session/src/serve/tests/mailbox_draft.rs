use pretty_assertions::assert_eq;

use super::*;
use crate::serve::tests::prompt_receipts_tests::tmux_model;

struct WakeFixture {
    temp: tempfile::TempDir,
    state: Arc<ServeState>,
    candidate: crate::coordination::NotificationCandidate,
}

impl WakeFixture {
    async fn new(agent: AgentKind) -> Self {
        let temp = tempfile::TempDir::new().expect("fixture");
        seed_session_with_runtime(temp.path(), "alpha", "codex", "modeled-alpha");
        seed_session_with_runtime(temp.path(), "beta", agent.as_str(), "modeled-beta");
        fs::write(temp.path().join("composer"), "").expect("composer");
        fs::write(temp.path().join("calls"), "").expect("calls");
        fs::write(temp.path().join("provider"), agent.as_str()).expect("provider");
        fs::write(temp.path().join("transcript"), "").expect("transcript");
        let tmux = tmux_model::install_wake(temp.path());
        let state = state(temp.path(), Some(TOKEN), tmux);
        let alpha = load_session_record(&state.context, "alpha").expect("sender");
        let beta = load_session_record(&state.context, "beta").expect("recipient");
        fs::write(temp.path().join("cursor-x"), "2").expect("cursor");
        fs::write(
            temp.path().join("identities.json"),
            serde_json::to_vec(&json!({
                "AGENT_SESSION_ID": beta.id,
                "AGENT_SESSION_STATE_DIR": crate::display_path(&state.context.state_dir),
                "AGENT_SESSION_RUNTIME_ID": beta.runtime.as_ref().expect("runtime").launch_id,
            }))
            .expect("identity json"),
        )
        .expect("write identities");
        let capability = provision_ready_coordination_fixture(&state.context, &alpha);
        provision_ready_coordination_fixture(&state.context, &beta);
        crate::activity::activate_runtime(&state.context, &beta).expect("activate");
        let runtime = &beta.runtime.as_ref().expect("runtime").launch_id;
        let kinds: &[&str] = if agent == AgentKind::Claude {
            &["stop_observed"]
        } else {
            &["turn_started", "turn_completed"]
        };
        for kind in kinds {
            let event = serde_json::from_value(json!({
                "schema_version": crate::activity::TURN_EVENT_VERSION,
                "event_id": format!("draft-fixture-{kind}"),
                "runtime_id": runtime, "provider": agent.as_str(),
                "provider_session_id": "provider-beta", "provider_turn_id": "fixture-turn",
                "kind": kind, "confidence": "authoritative"
            }))
            .expect("event");
            crate::activity::ingest_event(&state.context, &beta.id, event).expect("ingest");
        }
        let path = session_dir(&state.context, &beta.id).join("activity.json");
        let mut activity: Value =
            serde_json::from_slice(&fs::read(&path).expect("activity")).expect("json");
        activity["last_provider_event_at"] = json!("2000-01-01T00:00:00Z");
        fs::write(path, serde_json::to_vec(&activity).expect("json")).expect("activity");
        send_notification_fixture(&state, capability.trim(), "draft-wake-fixture").await;
        let candidate = crate::coordination::pending_notifications(&state.context)
            .expect("notifications")
            .pop()
            .expect("candidate");
        Self {
            temp,
            state,
            candidate,
        }
    }

    fn check_draft(&self) -> Result<(), CliError> {
        let record = load_session_record(&self.state.context, "beta")?;
        crate::send_guard::require_empty_composer(
            &self.state.context, &record, &self.state.tmux_bin,
        )
    }

    fn assert_no_input(&self, draft: &str) {
        assert_eq!(
            fs::read_to_string(self.temp.path().join("composer")).unwrap(),
            draft
        );
        assert!(
            !self.temp.path().join("submissions").exists(),
            "operator input must never be submitted"
        );
        let calls = fs::read_to_string(self.temp.path().join("calls")).unwrap();
        assert!(
            !calls.contains("paste-buffer"),
            "deferred wake must not paste"
        );
        assert!(
            !calls.contains("send-keys"),
            "deferred wake must not press a key"
        );
    }
}

mod notices {
    include!("mailbox_notice_terminal.rs");
}

mod stale_drafts {
    include!("mailbox_draft/stale_drafts.rs");
}

mod unresponsive {
    include!("mailbox_draft/unresponsive.rs");
}

mod residue_discard {
    include!("mailbox_draft/residue_discard.rs");
}

mod idle_failure {
    include!("mailbox_draft/idle_failure.rs");
}
