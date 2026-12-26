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

#[tokio::test]
async fn uncertain_freeze_fences_other_requests_and_actors_until_readback() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    write(&ctx, &target);
    let close = |principal, key| {
        Operation::new(
            principal,
            key,
            &target,
            Change::Close {
                orphan_children: false,
            },
        )
        .unwrap()
    };
    let first = close(actor(), "first");
    let mut other = actor();
    other.0.incarnation = "another".into();
    let competing = close(other, "second");
    let writer = Writer::new(&ctx);
    let ready = writer.inspect(&first).await.unwrap();
    let stale = writer.inspect(&competing).await.unwrap();
    let mut effects = 0;
    for (op, check) in [(&first, ready), (&competing, stale)] {
        let error = Writer::new(&ctx)
            .execute(op, check, |step| {
                assert_eq!(step, Step::Freeze);
                effects += 1;
                None
            })
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Reconcile);
    }
    assert_eq!(effects, 1);
    let third = close(actor(), "third");
    assert_eq!(
        writer.inspect(&third).await.err().unwrap().outcome,
        Outcome::Reconcile
    );
    writer
        .reconcile(&first, Proof::Frozen(first.target.clone()))
        .unwrap();
    assert!(matches!(
        writer.inspect(&third).await,
        Ok(Inspection::Eligible(_))
    ));
}

fn rebuild(ctx: &CliContext, key: &str, expected: &Target, change: Change) -> Result<Operation> {
    Operation::for_target(ctx, actor(), key, expected.clone(), change)
}

#[tokio::test]
async fn rebuild_reparent_after_lost_reply_and_revision_change() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let mut target = record("worker", false);
    let next = record("next", false);
    write(&ctx, &target);
    write(&ctx, &next);
    let expected = Target::from_record(&target).unwrap();
    let successor = Target::from_record(&next).unwrap();
    let request = || {
        rebuild(
            &ctx,
            "move",
            &expected,
            Change::Reparent {
                successor: successor.clone(),
                work_id: "work".into(),
                if_revision: 3,
            },
        )
    };
    {
        let op = request().unwrap();
        let writer = Writer::new(&ctx);
        let inspected = writer.inspect(&op).await.unwrap();
        let error = writer
            .execute(&op, inspected, |step| {
                assert_eq!(step, Step::Reparent);
                let lineage = target.lineage.as_mut().unwrap();
                lineage.parent_revision += 1;
                lineage.parent = Some(crate::lineage::SessionRef {
                    machine: next.lineage.as_ref().unwrap().machine.clone(),
                    session_id: next.id.clone(),
                    session_created_at: next.created_at.clone(),
                    session_incarnation: None,
                });
                write(&ctx, &target);
                None
            })
            .await
            .unwrap_err();
        assert_eq!(error.outcome, Outcome::Reconcile);
    }
    let restarted = Writer::new(&ctx);
    let replay = request();
    let outcome = match &replay {
        Ok(op) => restarted.inspect(op).await.err().unwrap().outcome,
        Err(err) => err.outcome,
    };
    assert_eq!(outcome, Outcome::Reconcile);
    restarted
        .reconcile(
            &replay.unwrap(),
            Proof::Reparented {
                child: expected.clone(),
                parent: successor.clone(),
                revision: 4,
            },
        )
        .unwrap();
    assert!(matches!(
        restarted.inspect(&request().unwrap()).await,
        Ok(Inspection::Complete(Proof::Reparented { revision: 4, .. }))
    ));
}

#[tokio::test]
async fn rebuild_confirmed_delete_without_a_session_record() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    write(&ctx, &target);
    let expected = Target::from_record(&target).unwrap();
    let request = |identity: &Target| {
        rebuild(
            &ctx,
            "close",
            identity,
            Change::Close {
                orphan_children: false,
            },
        )
    };
    {
        let op = request(&expected).unwrap();
        let writer = Writer::new(&ctx);
        for step in [Step::Freeze, Step::Delete] {
            let checked = writer.inspect(&op).await.unwrap();
            writer
                .execute(&op, checked, |actual| {
                    assert_eq!(actual, step);
                    if step == Step::Freeze {
                        return Some(Proof::Frozen(expected.clone()));
                    }
                    fs::rename(
                        crate::session_dir(&ctx, &target.id),
                        root.path().join("removed"),
                    )
                    .unwrap();
                    Some(Proof::Removed(expected.clone()))
                })
                .await
                .unwrap();
        }
    }
    let restarted = Writer::new(&ctx);
    let replay = request(&expected);
    assert!(
        replay.is_ok(),
        "confirmed delete must replay after record removal"
    );
    assert!(matches!(restarted.inspect(&replay.unwrap()).await,
        Ok(Inspection::Complete(Proof::Removed(t))) if t == expected));
    let mut wrong = expected.clone();
    wrong.runtime_generation += 1;
    assert_eq!(request(&wrong).err().unwrap().code, "request-conflict");
    let changed = rebuild(
        &ctx,
        "close",
        &expected,
        Change::Close {
            orphan_children: true,
        },
    );
    assert_eq!(changed.err().unwrap().code, "request-conflict");
}

#[tokio::test]
async fn refused_post_write_recheck_releases_the_target() {
    let root = tempfile::tempdir().unwrap();
    let ctx = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    write(&ctx, &target);
    let expected = Target::from_record(&target).unwrap();
    let close = |key| {
        rebuild(
            &ctx,
            key,
            &expected,
            Change::Close {
                orphan_children: false,
            },
        )
        .unwrap()
    };
    let first = close("first");
    let writer = Writer::new(&ctx);
    writer.inspect(&first).await.unwrap();
    let error = receipts::Store::open(&ctx, &first)
        .unwrap()
        .attempt(|| Err(missing("authority-validity")))
        .unwrap_err();
    assert_eq!(error.code, "authority-validity");
    for key in ["first", "second"] {
        assert!(matches!(
            Writer::new(&ctx).inspect(&close(key)).await,
            Ok(Inspection::Eligible(_))
        ));
    }
}
