use super::*;
use crate::{CliContext, SessionRecord};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::fs;

pub(super) fn record(id: &str, managed: bool) -> SessionRecord {
    serde_json::from_value(json!({
        "schema_version":crate::SESSION_DOCUMENT_VERSION, "id":id, "agent":"codex",
        "mode":"interactive", "cwd":"/workspace", "tmux_session":"fixture",
        "created_at":"2026-01-01T00:00:00.123Z", "updated_at":"2026-01-01T00:00:00Z",
        "title":"private-marker", "agent_args":["private-marker"],"lifecycle_managed":managed,
        "runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,
            "started_at":"2026-01-01T00:00:00Z","launch_id":format!("run-{id}")},
        "lineage":{"schema_version":"agent-session.session-lineage.v2","machine":"node",
            "parent":null,"opener":null,"parent_revision":3,"starter":{"kind":"operator","via":"cli"}}
    })).unwrap()
}

pub(super) fn actor() -> Principal {
    Principal(Identity {
        machine: "node".into(),
        session_id: "operator".into(),
        created_at: 1,
        incarnation: "principal".into(),
    })
}

fn activity(context: &CliContext, phase: &str) {
    fs::write(crate::session_dir(context, "worker").join("activity.json"),json!({
        "schema_version":"agent-session.activity.v1","runtime_id":"run-worker","runtime_generation":1,
        "seen_event_count":0, "state":{"schema_version":"agent-session.turn-state.v1",
        "phase":phase,"phase_changed_at":"2026-01-01T00:00:00Z","revision":2,
        "source":{"kind":"provider_hook","confidence":"authoritative"}}
    }).to_string()).unwrap();
}

pub(super) fn write(context: &CliContext, record: &SessionRecord) {
    crate::write_session_record(context, record).unwrap();
    if record.id == "worker" {
        activity(context, "waiting");
    }
}

fn child(context: &CliContext, parent: &SessionRecord, id: &str) {
    let mut c = record(id, false);
    c.lineage.as_mut().unwrap().parent = Some(crate::lineage::SessionRef {
        machine: "node".into(),
        session_id: parent.id.clone(),
        session_created_at: parent.created_at.clone(),
        session_incarnation: None,
    });
    write(context, &c);
}

fn unread(context: &CliContext) {
    let path = context.state_dir.join("coordination/registry.json");
    crate::write_private_file(&path, &serde_json::to_vec(&json!({
        "schema_version":"agent-session.coordination-registry.v1","messages":[{
            "schema_version":"agent-session.message.v1","message_id":"notice",
            "sender_session_id":"sender","sender_incarnation":"run-sender",
            "recipient_session_id":"worker","recipient_incarnation":"run-worker",
            "state":"unread","revision":1,"reply_depth":0,"created_at":"2026-01-01T00:00:00Z",
            "created_at_epoch":1,"expires_at":"2030-01-01T00:00:00Z","expires_at_epoch":1893456000,
            "body_bytes":14,"body":"private-marker"
        }]
    })).unwrap()).unwrap();
}

#[tokio::test]
async fn close_rechecks_exact_native_evidence_before_effect() {
    for race in [
        "new-child",
        "replace-child",
        "turn",
        "mail",
        "runtime",
        "parent",
        "classification",
        "intact",
    ] {
        let root = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: root.path().into(),
            host: None,
        };
        let mut target = record("worker", false);
        write(&context, &target);
        if race == "replace-child" {
            child(&context, &target, "old");
        }
        let writer = Writer::new(&context);
        let op = Operation::new(
            actor(),
            "close",
            &target,
            Change::Close {
                orphan_children: race == "replace-child",
            },
        )
        .unwrap();
        let checked = writer.inspect(&op).await.unwrap();
        match race {
            "replace-child" => {
                fs::rename(
                    crate::session_dir(&context, "old"),
                    root.path().join("retired"),
                )
                .unwrap();
                child(&context, &target, "new");
            }
            "new-child" => child(&context, &target, "new"),
            "turn" => activity(&context, "working"),
            "mail" => unread(&context),
            "runtime" => {
                target.runtime.as_mut().unwrap().generation += 1;
                write(&context, &target);
            }
            "parent" => {
                target.lineage.as_mut().unwrap().parent_revision += 1;
                write(&context, &target);
            }
            "classification" => {
                target.extra.insert("lifecycle_managed".into(), json!(true));
                write(&context, &target);
            }
            _ => {}
        }
        let mut effects = 0;
        let result = writer
            .execute(&op, checked, |step| {
                effects += 1;
                assert_eq!(step, Step::Freeze);
                None
            })
            .await;
        assert_eq!(effects, usize::from(race == "intact"), "{race}");
        assert_eq!(
            result.unwrap_err().outcome,
            if race == "intact" {
                Outcome::Reconcile
            } else {
                Outcome::Changed
            },
            "{race}"
        );
    }
}

#[tokio::test]
async fn unreadable_child_and_missing_turn_are_unknown_not_zero() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    crate::write_session_record(&context, &target).unwrap();
    let op = Operation::new(
        actor(),
        "request",
        &target,
        Change::Close {
            orphan_children: false,
        },
    )
    .unwrap();
    let writer = Writer::new(&context);
    assert_eq!(
        writer.inspect(&op).await.err().unwrap().outcome,
        Outcome::EvidenceNeeded
    );
    activity(&context, "waiting");
    fs::create_dir(crate::session_dir(&context, "broken")).unwrap();
    assert_eq!(
        writer.inspect(&op).await.err().unwrap().outcome,
        Outcome::EvidenceNeeded
    );
}

#[tokio::test]
async fn removed_or_reused_successor_cannot_receive_a_child() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    let mut successor = record("next", false);
    write(&context, &target);
    write(&context, &successor);
    let op = Operation::new(
        actor(),
        "move",
        &target,
        Change::Reparent {
            successor: Target::from_record(&successor).unwrap(),
            work_id: "work".into(),
            if_revision: 3,
        },
    )
    .unwrap();
    let writer = Writer::new(&context);
    let checked = writer.inspect(&op).await.unwrap();
    successor.created_at = "2026-01-01T00:00:00.124Z".into();
    write(&context, &successor);
    assert_eq!(
        writer
            .execute(&op, checked, |_| panic!("reparented to replacement"))
            .await
            .unwrap_err()
            .outcome,
        Outcome::Changed
    );
}

#[test]
fn principal_requires_native_authentication() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    write(&context, &record("worker", false));
    let err = Principal::session(&context, "worker", "private-marker")
        .err()
        .unwrap();
    assert_eq!(err.outcome, Outcome::Denied);
    assert!(!format!("{err:?}").contains("private-marker"));
}
