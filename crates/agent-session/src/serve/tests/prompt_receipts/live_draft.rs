use super::*;
use crate::send_guard::{Admission, GuardArgs};
use pretty_assertions::assert_eq;

#[test]
fn live_draft_rechecks_each_key_and_distinguishes_possible_effects() {
    for stop in 1..=6 {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path();
        let launch = seed_claude_prompt_session(root, "editing");
        let tmux = guard_tmux(root, "editing");
        let st = state(root, Some(TOKEN), tmux.clone());
        make_idle(&st.context, "editing", &launch);
        fs::write(root.join("live-draft"), "").unwrap();
        fs::write(root.join("composer"), "café").unwrap();
        let _lock = crate::acquire_session_record_lock(&st.context, "editing").unwrap();
        let record = load_session_record(&st.context, "editing").unwrap();
        let admission = Admission {
            context: &st.context,
            record: &record,
            args: &GuardArgs {
                require_idle: true,
                expect_runtime: Some(launch),
                ..Default::default()
            },
            stopped_idle: &Default::default(),
            tmux_bin: &tmux,
            verify_composer: false,
            deadline: std::time::Instant::now() + Duration::from_secs(5),
        };
        let checks = std::cell::Cell::new(0);
        let result = admission.clear_live_draft(
            "café",
            Some(&|| {
                checks.set(checks.get() + 1);
                if checks.get() == stop {
                    return Err(CliError::runtime(
                        "guard-changed",
                        "input no longer allowed",
                        None,
                    ));
                }
                Ok(())
            }),
        );
        if stop == 1 {
            assert_eq!(result.err().unwrap().code(), "guard-changed");
        } else {
            let edit = result.unwrap();
            assert_eq!(edit.cleared, stop == 6);
            assert_eq!(
                edit.composer_empty,
                if stop == 6 { Some(true) } else { None }
            );
        }
        let log = fs::read_to_string(root.join("transport-calls")).unwrap();
        assert_eq!(log.matches("send-keys").count(), stop - 1);
        assert_eq!(
            fs::read_to_string(root.join("composer")).unwrap(),
            if stop == 6 { "" } else { "café" }
        );
    }
}
