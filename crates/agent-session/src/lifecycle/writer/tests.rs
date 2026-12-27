use super::native_tests::{actor, record, write};
use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn lost_reply_never_repeats_an_uncertain_effect() {
    let root = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: root.path().into(),
        host: None,
    };
    let target = record("worker", false);
    write(&context, &target);
    let op = Operation::new(
        actor(),
        "delete",
        &target,
        Change::Close {
            orphan_children: false,
        },
    )
    .unwrap();
    let writer = Writer::new(&context);
    let checked = writer.inspect(&op).await.unwrap();
    writer
        .execute(&op, checked, |step| {
            assert_eq!(step, Step::Freeze);
            Some(Proof::Frozen(op.target.clone()))
        })
        .await
        .unwrap();
    let mut effects = 0;
    for _ in 0..2 {
        let restarted = Writer::new(&context);
        let result = match restarted.inspect(&op).await {
            Ok(checked) => {
                restarted
                    .execute(&op, checked, |step| {
                        assert_eq!(step, Step::Delete);
                        effects += 1;
                        std::fs::rename(
                            crate::session_dir(&context, "worker"),
                            root.path().join("removed"),
                        )
                        .unwrap();
                        None
                    })
                    .await
            }
            Err(error) => Err(error),
        };
        assert_eq!(result.unwrap_err().outcome, Outcome::Reconcile);
    }
    assert_eq!(effects, 1, "retry must reconcile the uncertain delete");
    let mut other = op.target.clone();
    other.runtime_generation += 1;
    assert!(writer.reconcile(&op, Proof::Removed(other)).is_err());
    writer
        .reconcile(&op, Proof::Removed(op.target.clone()))
        .unwrap();
    assert!(
        matches!(writer.inspect(&op).await.unwrap(),Inspection::Complete(Proof::Removed(t)) if t==op.target)
    );
}
