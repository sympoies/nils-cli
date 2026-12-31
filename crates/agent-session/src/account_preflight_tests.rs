use super::*;
use pretty_assertions::assert_eq;

#[test]
fn automatic_claude_restarts_keep_the_runtime_and_queued_intent() {
    let lock = GlobalStateLock::new();
    for route in ["queued", "recovery", "failover"] {
        let tmp = tempfile::tempdir().unwrap();
        let _broker = if route == "recovery" {
            broker(tmp.path(), &lock)
        } else {
            failover_broker(tmp.path(), &lock, json!("beta"))
        };
        let context = context(tmp.path());
        let tmux = fake_tmux(tmp.path());
        let mut record = launched_runtime(&context, tmp.path(), &tmux, true);
        let (dir, identity) = crate::restart::tests::preflight_tests::scope(&context, &mut record);
        fs::write(
            dir.join("cgroup.procs"),
            format!("{}\n{}\n", identity.pane_pid, std::process::id()),
        )
        .unwrap();
        let expected = "restart-detached-processes";
        match route {
            "queued" => {
                crate::claude_account::queue_next(&mut record, "beta").unwrap();
                crate::write_session_record(&context, &record).unwrap();
                let result = crate::session_account::claude_idle::apply_queued(&context, ID, &tmux);
                assert!(result.is_err_and(|error| error.code() == expected));
                let current = load_session_record(&context, ID).unwrap();
                assert_eq!(
                    crate::claude_account::queued_next_account(&current).as_deref(),
                    Some("beta")
                );
            }
            "recovery" => {
                fail_authentication(&context, &record);
                tick(&context, &record, &tmux, 100);
                publish(tmp.path(), 2);
                tick(&context, &record, &tmux, 115);
                assert_eq!(recovery_receipt(&context)["last_reason"], expected);
            }
            _ => {
                fail_authentication(&context, &record);
                exhausted(&context, &record, &tmux);
                crate::auth_incident::failover::tick(
                    &context,
                    &record,
                    &tmux,
                    jiff::Timestamp::now().as_second(),
                )
                .unwrap();
                assert_eq!(failover_receipt(&context)["reason"], expected);
            }
        }
        assert_eq!(
            launch_id(&load_session_record(&context, ID).unwrap()),
            launch_id(&record)
        );
        assert_eq!(crate::session_status(&context, &tmux, &record), "running");
        assert!(!log(tmp.path()).contains("if-shell"));
    }
}
