use super::*;
use pretty_assertions::{assert_eq, assert_ne};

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

#[test]
fn queued_switch_waits_for_slow_attached_provider() {
    slow_attached_provider(true);
}

#[test]
fn forced_restart_waits_for_slow_attached_provider() {
    slow_attached_provider(false);
}

fn slow_attached_provider(queued: bool) {
    use crate::tmux_probe_fixture::{self, Probe};

    let lock = GlobalStateLock::new();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let _broker = failover_broker(root, &lock, json!("beta"));
    let context = context(root);
    let tmux = fake_tmux(root);
    let _observations = tmux.synchronous_observations();
    fs::write(root.join("slow-exit"), "").unwrap();
    fs::write(root.join("hold-exit"), "").unwrap();
    let mut record = launched_runtime(&context, root, &tmux, true);
    let old = launch_id(&record).unwrap();
    let (_, mut identity) = crate::restart::tests::preflight_tests::scope(&context, &mut record);
    // Only the pane belongs to this scope. The real liveness probe follows
    // its captured PID through HUP, then verifies the scope is absent.
    identity.cgroup_mount = Some(crate::capture_linux_cgroup_mount_identity().unwrap());
    identity
        .control_group_members
        .push(crate::TmuxProcessIdentity {
            pid: identity.pane_pid,
            start_time: identity.pane_start_time.unwrap(),
        });
    let _probe = tmux_probe_fixture::install(&tmux, Probe::Running(Box::new(identity)));

    if queued {
        crate::claude_account::queue_next(&mut record, "beta").unwrap();
        crate::write_session_record(&context, &record).unwrap();
        let result = crate::session_account::claude_idle::apply_queued(&context, ID, &tmux);
        assert!(
            result.is_ok(),
            "queued switch failed after tmux kill\n{result:?}"
        );
    } else {
        let ready = on_relaunched_prompt(&context, root, &old);
        let result = restart(&context, &restart_args(&tmux, true, 30));
        assert!(
            result.is_ok(),
            "forced restart failed after tmux kill\n{result:?}"
        );
        ready.join().unwrap();
        let receipt = result.unwrap();
        assert_eq!(receipt.stop_method, Some("terminated"));
        assert_eq!(receipt.outcome, "ready");
    }

    assert!(root.join("provider-exited").exists());
    assert_eq!(log(root).matches("if-shell").count(), 1);
    assert_eq!(log(root).matches("new-session").count(), 2);
    let current = load_session_record(&context, ID).unwrap();
    assert_ne!(launch_id(&current).unwrap(), old);
    assert_eq!(current.runtime.as_ref().unwrap().generation, 3);
    assert_eq!(
        current.provider_resume.as_ref().unwrap().session_id,
        CONVERSATION
    );
    if queued {
        assert_eq!(
            crate::claude_account::applied_identity(&current).unwrap().0,
            "beta"
        );
        assert!(!crate::claude_account::has_queued_next(&current));
    }
}
