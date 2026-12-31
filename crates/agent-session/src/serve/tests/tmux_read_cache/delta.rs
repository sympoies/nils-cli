use super::*;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn attach_key_fences_warm_inventory() {
    let (temp, context) = glance_fixture();
    let mut record = load_session_record(&context, "first").unwrap();
    set_incarnation(&context, &mut record, 1);
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
root={}
case "$1:$*" in
    list-panes:*)
        activity=1
        [ ! -f "$root/backspace" ] || activity=2
        printf 'hs-first|%s|99|$1|100|%%1|123|0|0\n' "$activity"
        ;;
    has-session:*) exit 0 ;;
    show-environment:*)
        printf 'AGENT_SESSION_ID=first\nAGENT_SESSION_STATE_DIR=%s/state\nAGENT_SESSION_RUNTIME_ID=launch-1\n' "$root"
        ;;
    send-keys:*' BSpace') : > "$root/backspace" ;;
esac
"#,
            shell_words::quote(temp.path().to_str().unwrap()),
        ),
    );
    let state = state(&context.state_dir, Some(TOKEN), tmux.clone());
    let before = state.tmux_cache.snapshot(&tmux).unwrap();
    let generation = state.tmux_cache.test_generation();
    assert_eq!(
        before.inventory.last_activity("hs-first"),
        Some("1970-01-01T00:00:01Z")
    );
    handle_input(
        AttachInput {
            context: &context,
            tmux: &tmux,
            cache: state.tmux_cache.clone(),
        },
        &record,
        "hs-first:0.0",
        r#"{"key":"backspace"}"#,
        &mut false,
        &tokio::sync::Mutex::new(()),
    )
    .await
    .unwrap();
    assert!(
        temp.path().join("backspace").exists(),
        "Backspace reached tmux"
    );
    // The command can outlast the TTL under load. Check the write fence
    // independently, then verify the next snapshot observes the updated pane.
    assert_eq!(
        state.tmux_cache.test_generation(),
        generation + 1,
        "attach input must advance the inventory generation"
    );
    let after = state.tmux_cache.snapshot(&tmux).unwrap();
    assert_eq!(
        after.inventory.last_activity("hs-first"),
        Some("1970-01-01T00:00:02Z"),
        "attach input must fence the warmed inventory"
    );
}

#[tokio::test]
async fn overlapping_glance_observes_replacement_incarnation() {
    assert_overlapping_glance_observes_current_pane(true).await;
}

#[tokio::test]
async fn overlapping_glance_observes_out_of_band_replacement() {
    assert_overlapping_glance_observes_current_pane(false).await;
}

async fn assert_overlapping_glance_observes_current_pane(update_registry: bool) {
    let (temp, context) = glance_fixture();
    let mut record = load_session_record(&context, "first").unwrap();
    set_incarnation(&context, &mut record, 1);
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
[ "$#" -gt 0 ] || exit 0
root={}
if [ -f "$root/replace" ]; then
    printf '99|$2|100|%%2|102|1\nreplacement pane\n'
else
    : > "$root/started"
    sleep 0.55
    printf '99|$1|100|%%1|101|1\nold pane\n'
fi
"#,
            shell_words::quote(temp.path().to_str().unwrap()),
        ),
    );
    // The first start of a new script can be slow (sympoies/nils-cli#4949).
    // Finish it before the captures run against their time limit.
    nils_test_support::cmd::retry_executable_file_busy(|| {
        std::process::Command::new(&tmux).status()
    })
    .unwrap();
    let app = router(state(&context.state_dir, Some(TOKEN), tmux));
    let old = tokio::spawn(call(app.clone(), get("/sessions/first/glance")));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !temp.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first pane capture started");
    fs::write(temp.path().join("replace"), "").unwrap();
    if update_registry {
        set_incarnation(&context, &mut record, 2);
    }
    assert!(!old.is_finished(), "capture must overlap the replacement");
    let (status, newer) = call(app, get("/sessions/first/glance")).await;
    let (older_status, older) = old.await.unwrap();
    assert_eq!(older_status, StatusCode::OK, "{older}");
    assert_eq!(older["data"]["glance"]["tail"], "old pane\n");
    assert_eq!(status, StatusCode::OK, "{newer}");
    assert_eq!(
        newer["data"]["glance"]["tail"], "replacement pane\n",
        "a request after capture began must observe the replacement"
    );
}

fn set_incarnation(context: &CliContext, record: &mut SessionRecord, generation: u64) {
    let launch_id = format!("launch-{generation}");
    record.runtime = Some(crate::RuntimeInfo {
        kind: "tmux".into(),
        tmux_session: record.tmux_session.clone(),
        generation,
        started_at: jiff::Timestamp::now().to_string(),
        launch_id: launch_id.clone(),
        extra: Default::default(),
    });
    record.extra.insert(
        "delete_tmux_identity".into(),
        json!({"launch_id":launch_id, "session_id":format!("${generation}"), "pane_id":format!("%{generation}"), "pane_pid":100 + generation}),
    );
    crate::write_session_record(context, record).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_caps_distinct_glance_probes() {
    let (temp, context) = glance_fixture();
    let calls = temp.path().join("probe-log");
    let tmux = executable(
        &temp.path().join("tmux"),
        &format!(
            r#"#!/bin/sh
log={}
printf 'start\n' >> "$log"
sleep 0.2
printf '99|$1|100|%%1|123|1\nsynthetic pane\n'
printf 'finish\n' >> "$log"
"#,
            shell_words::quote(calls.to_str().unwrap()),
        ),
    );
    let app = router(state(&context.state_dir, Some(TOKEN), tmux));
    let mut requests = tokio::task::JoinSet::new();
    for tail in 1..=16 {
        let uri = format!("/sessions/first/glance?tail={tail}");
        requests.spawn(call(app.clone(), get(&uri)));
    }
    while let Some(result) = requests.join_next().await {
        let (status, body) = result.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["glance"]["tail"], "synthetic pane\n");
    }
    let (mut peak, mut active, mut total) = (0, 0, 0);
    for line in fs::read_to_string(calls).unwrap().lines() {
        match line {
            "start" => {
                active += 1;
                total += 1;
                peak = peak.max(active);
            }
            "finish" => active -= 1,
            _ => panic!("unexpected fake tmux log: {line}"),
        }
    }
    assert_eq!(total, 16, "all distinct glance flights must finish");
    assert_eq!(active, 0);
    assert!(peak <= 4, "daemon probe limit exceeded: {peak} active");
}
