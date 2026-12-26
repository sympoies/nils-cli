use super::native_tests::{actor, record, write};
use super::*;
use pretty_assertions::assert_eq;
use std::fs;

#[tokio::test]
async fn restart_replays_confirmed_prefix_and_rejects_conflicting_reuse() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    let op = Operation::new(
        actor(),
        "create",
        &target,
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    let writer = Writer::new(&context);
    let checked = writer.inspect(&op).await.unwrap();
    writer
        .execute(&op, checked, |step| {
            assert_eq!(step, Step::Reserve);
            write(&context, &target);
            Some(Proof::Reserved(op.target.clone()))
        })
        .await
        .unwrap();
    let restarted = Writer::new(&context);
    let checked = restarted.inspect(&op).await.unwrap();
    let mut launches = 0;
    restarted
        .execute(&op, checked, |step| {
            assert_eq!(step, Step::Launch);
            launches += 1;
            Some(Proof::Launched(op.target.clone()))
        })
        .await
        .unwrap();
    assert!(matches!(Writer::new(&context).inspect(&op).await.unwrap(),
        Inspection::Complete(Proof::Launched(t)) if t==op.target));
    assert_eq!(launches, 1);
    let changed = Operation::new(
        actor(),
        "create",
        &target,
        Change::Start {
            work_id: "other".into(),
        },
    )
    .unwrap();
    assert_eq!(
        writer.inspect(&changed).await.err().unwrap().outcome,
        Outcome::Denied
    );
    let mut other = actor();
    other.0.incarnation = "other".into();
    let changed = Operation::new(
        other,
        "create",
        &target,
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    assert_eq!(
        writer.inspect(&changed).await.err().unwrap().outcome,
        Outcome::Denied
    );
}

#[tokio::test]
async fn competing_parent_changes_use_one_attempt_and_require_exact_readback() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    let next = record("next", false);
    write(&context, &target);
    write(&context, &next);
    let successor = Target::from_record(&next).unwrap();
    let op = Operation::new(
        actor(),
        "move",
        &target,
        Change::Reparent {
            work_id: "task".into(),
            successor: successor.clone(),
            if_revision: 3,
        },
    )
    .unwrap();
    let writer = Writer::new(&context);
    let first = writer.inspect(&op).await.unwrap();
    let second = writer.inspect(&op).await.unwrap();
    let mut writes = 0;
    for check in [first, second] {
        let failed = writer
            .execute(&op, check, |step| {
                assert_eq!(step, Step::Reparent);
                writes += 1;
                None
            })
            .await
            .unwrap_err();
        assert_eq!(failed.outcome, Outcome::Reconcile);
    }
    assert_eq!(writes, 1);
    let restarted = Writer::new(&context);
    let proof = |revision| Proof::Reparented {
        child: op.target.clone(),
        parent: successor.clone(),
        revision,
    };
    assert_eq!(
        restarted.reconcile(&op, proof(3)).unwrap_err().outcome,
        Outcome::Reconcile
    );
    assert_eq!(
        restarted.reconcile(&op, proof(4)).unwrap_err().outcome,
        Outcome::Reconcile
    );
    let mut moved = target.clone();
    let lineage = moved.lineage.as_mut().unwrap();
    lineage.parent_revision += 1;
    lineage.parent = Some(crate::lineage::SessionRef {
        machine: "node".into(),
        session_id: next.id,
        session_created_at: next.created_at,
        session_incarnation: None,
    });
    write(&context, &moved);
    restarted.reconcile(&op, proof(4)).unwrap();
    assert!(
        matches!(writer.inspect(&op).await.unwrap(),Inspection::Complete(result) if result==proof(4))
    );
    for entry in fs::read_dir(root.path().join("lifecycle-operations")).unwrap() {
        let contents = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!contents.contains("private-marker"));
        assert!(!contents.contains("operator"));
    }
}

#[tokio::test]
async fn receipt_directory_cannot_redirect_an_operation() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    std::os::unix::fs::symlink(other.path(), root.path().join("lifecycle-operations")).unwrap();
    let target = record("worker", false);
    let op = Operation::new(
        actor(),
        "create",
        &target,
        Change::Start {
            work_id: "task".into(),
        },
    )
    .unwrap();
    assert!(Writer::new(&context).inspect(&op).await.is_err());
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}
