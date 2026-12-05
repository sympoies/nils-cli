use super::*;
use pretty_assertions::assert_eq;

fn set_up_inventory(fixture: &DirectFixture) -> PathBuf {
    let record_path = fixture
        .tmp
        .path()
        .join("sessions/direct-reply/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    record["delete_tmux_identity"] = json!({
        "launch_id": fixture.launch,
        "session_id": "$1",
        "pane_id": "%1",
        "pane_pid": 123
    });
    fs::write(record_path, serde_json::to_vec(&record).unwrap()).unwrap();
    let tmux = fixture.tmp.path().join("guard-tmux");
    fs::rename(&tmux, fixture.tmp.path().join("guard-delivery")).unwrap();
    fs::write(
        &tmux,
        r#"#!/bin/sh
root=FIXTURE_ROOT
case "$1" in
    list-panes)
        printf 'list-panes\n' >> "$root/transport-calls"
        [ -f "$root/inventory" ] || exit 2
        read -r inventory < "$root/inventory"
        if [ "$inventory" = stall ]; then exec sleep 10; fi
        printf '%s\n' "$inventory"
        exit 0
        ;;
    display-message)
        case "$*" in
            *'#{pid}|'*)
                IFS='|' read -r name activity server session created pane pid rest < "$root/inventory"
                case "$*" in
                    *'capture-pane'*)
                        printf '%s|%s|%s|%s|%s|%s\n' "$server" "$session" "$created" "$pane" "$pid" "$activity"
                        draft=$(cat "$root/composer")
                        printf '%s\n' "❯ $draft"
                        ;;
                    *) printf '%s|%s|%s|%s|%s\n' "$server" "$session" "$created" "$pane" "$pid" ;;
                esac
                exit 0
                ;;
        esac
        ;;
    send-keys)
        case "$*" in
            *' Enter'|*' BSpace') ;;
            *) exit 0 ;;
        esac
        ;;
esac
exec "$root/guard-delivery" "$@"
"#.replace("FIXTURE_ROOT", &shell_words::quote(&fixture.tmp.path().to_string_lossy())),
    )
    .unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    let inventory = fixture.tmp.path().join("inventory");
    fs::write(
        &inventory,
        "hs-claude-direct-reply|1|99|$1|100|%1|123|0|0\n",
    )
    .unwrap();
    inventory
}

async fn expect_refusal(fixture: &DirectFixture, code: &str) {
    let submitted = fixture.tmp.path().join("submitted");
    let previous_submission = fs::read(&submitted).ok();
    let entered = fixture.tmp.path().join("enter-count");
    let previous_enter_count = fs::read(&entered).ok();
    let (_, response) = fixture.submit("prompt", fixture.body("prompt")).await;
    assert_eq!(response["error"]["code"], code, "{response}");
    assert_eq!(fs::read(submitted).ok(), previous_submission);
    assert_eq!(fs::read(entered).ok(), previous_enter_count);
}

#[tokio::test]
async fn same_name_replacement_refuses_admission() {
    let fixture = DirectFixture::new("claude");
    let inventory = set_up_inventory(&fixture);
    let (status, body) = call(router(fixture.state.clone()), get("/sessions")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let record = load_session_record(&fixture.state.context, "direct-reply").unwrap();
    fs::write(
        inventory,
        format!("{}|1|99|$2|101|%2|124|0|0\n", record.tmux_session),
    )
    .unwrap();
    expect_refusal(&fixture, "send-identity-mismatch").await;
}

#[tokio::test]
async fn refresh_error_refuses_admission() {
    let fixture = DirectFixture::new("claude");
    let inventory = set_up_inventory(&fixture);
    fs::remove_file(inventory).unwrap();
    expect_refusal(&fixture, "send-identity-unobservable").await;
}

#[tokio::test]
async fn refresh_timeout_refuses_admission() {
    let fixture = DirectFixture::new("claude");
    let inventory = set_up_inventory(&fixture);
    fs::write(inventory, "stall").unwrap();
    tokio::time::timeout(
        Duration::from_secs(4),
        expect_refusal(&fixture, "send-identity-unobservable"),
    )
    .await
    .expect("admission must refuse before the stalled tmux exits");
}

#[tokio::test]
async fn post_write_admission_refreshes_warm_identity() {
    let fixture = DirectFixture::new("claude");
    let context = &fixture.state.context;
    let mut other = test_record("other", "hs-other");
    other.agent = "dsh".into();
    fs::create_dir_all(session_dir(context, &other.id)).unwrap();
    crate::write_session_record(context, &other).unwrap();
    let inventory = set_up_inventory(&fixture);
    let record = load_session_record(&fixture.state.context, "direct-reply").unwrap();
    fs::write(
        &inventory,
        format!("{}|1|99|$1|100|%1|123|0|0\n", record.tmux_session),
    )
    .unwrap();
    let (status, response) = call(router(fixture.state.clone()), get("/sessions")).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    fs::write(
        inventory,
        format!("{}|1|99|$2|101|%2|124|0|0\n", record.tmux_session),
    )
    .unwrap();
    let (status, response) = call(
        router(fixture.state.clone()),
        patch_json("/sessions/other", Some(TOKEN), json!({"title":"Updated"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    expect_refusal(&fixture, "send-identity-mismatch").await;
    let calls = fs::read_to_string(fixture.tmp.path().join("transport-calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("list-panes"))
            .count(),
        2
    );
}

#[tokio::test]
async fn admission_observes_composer_change_within_read_cache_window() {
    let fixture = DirectFixture::new("claude");
    set_up_inventory(&fixture);
    let app = router(fixture.state.clone());
    let (status, glance) = call(app.clone(), get("/sessions/direct-reply/glance")).await;
    assert_eq!(status, StatusCode::OK, "{glance}");
    assert_eq!(
        glance["data"]["glance"]["tail"].as_str().unwrap().trim(),
        "❯"
    );
    let calls = fixture.tmp.path().join("transport-calls");
    let tmux = fixture.state.tmux_bin.clone();
    let cache = fixture.state.tmux_cache.clone();
    let snapshot = tokio::task::spawn_blocking(move || cache.snapshot(&tmux).unwrap())
        .await
        .unwrap();
    assert!(snapshot.fresh_for_admission());

    fs::write(fixture.tmp.path().join("composer"), "owner draft").unwrap();
    assert!(snapshot.fresh_for_admission());
    expect_refusal(&fixture, "composer-not-empty").await;
    let observed = fs::read_to_string(calls).unwrap();
    assert_eq!(
        observed
            .lines()
            .filter(|line| *line == "list-panes")
            .count(),
        1,
        "the guarded probe must run while the inventory remains warm",
    );
    assert!(
        observed
            .lines()
            .any(|line| line.starts_with("[\"capture-pane\""))
    );
    assert!(!observed.lines().any(|line| line.contains("send-keys")));
}

#[tokio::test]
async fn live_admission_survives_warm_inventory_without_pane() {
    let fixture = DirectFixture::new("claude");
    let inventory = set_up_inventory(&fixture);
    let healthy = fs::read(&inventory).unwrap();
    fs::write(&inventory, "hs-other|1|99|$2|100|%2|124|0|0\n").unwrap();
    let snapshot = fixture
        .state
        .tmux_cache
        .snapshot(&fixture.state.tmux_bin)
        .unwrap();
    let record = load_session_record(&fixture.state.context, "direct-reply").unwrap();
    assert!(snapshot.managed(&record.tmux_session).is_none());
    fs::write(&inventory, healthy).unwrap();
    assert!(snapshot.fresh_for_admission());

    let (status, body) = fixture.submit("prompt", fixture.body("prompt")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "matching live pane must admit input: {body}"
    );
    let calls = fs::read_to_string(fixture.tmp.path().join("transport-calls")).unwrap();
    assert_eq!(
        calls.lines().filter(|line| *line == "list-panes").count(),
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.tmp.path().join("enter-count")).unwrap(),
        "1"
    );
}
