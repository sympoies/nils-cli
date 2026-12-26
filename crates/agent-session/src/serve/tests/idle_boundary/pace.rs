//! How often list requests observe one session.
use super::*;
use pretty_assertions::assert_eq;

/// The longest interval between two observations of an unchanged session.
const INTERVAL: Duration = Duration::from_secs(5);

/// The state of a real daemon. Other tests observe at every list request.
fn paced(mut state: Arc<ServeState>) -> Arc<ServeState> {
    Arc::get_mut(&mut state).unwrap().reply_observer = Default::default();
    state
}

fn reads(provider: &Provider) -> usize {
    provider.queue.watermark_reads.load(Ordering::SeqCst)
}

#[tokio::test]
async fn repeated_list_requests_observe_an_unchanged_session_once() {
    let temp = tempfile::TempDir::new().unwrap();
    let _budget = host_load_budget(temp.path());
    let (state, _launch, _lease, provider) = queue_fixture(temp.path());
    provider.busy.store(false, Ordering::SeqCst);
    let state = paced(state);
    let app = router(state.clone());
    let started = Instant::now();
    let first = boundary(&app).await;
    for _ in 0..20 {
        assert_eq!(boundary(&app).await, first);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    // A busy host can need longer than one interval for these requests.
    let intervals = started.elapsed().as_secs() / INTERVAL.as_secs();
    let allowed = 1 + usize::try_from(intervals).unwrap();
    let reads = reads(&provider);
    assert!(
        reads <= allowed,
        "{reads} observations, {allowed} are allowed"
    );
    settle_observations(&state).await;
}

/// Only one list request follows the change, so that request starts the
/// observation.
#[tokio::test]
async fn a_new_turn_is_observed_at_the_next_list_request() {
    let temp = tempfile::TempDir::new().unwrap();
    let _budget = host_load_budget(temp.path());
    let (state, launch, record) = claude_fixture(temp.path());
    let state = paced(state);
    let before = observe_claude(&state, &record).await;
    replay_hook(&state, &launch, "next-start", "turn_started");
    replay_hook(&state, &launch, "next-done", "turn_completed");
    // The first batch ends after it published its boundary.
    settle_observations(&state).await;
    let app = router(state.clone());
    let _ = list(&app).await;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let current = prompt_receipts::reply_delivery::projection(&state.context, &record);
        if current
            .flatten()
            .is_some_and(|now| now.token != before.token)
        {
            break;
        }
        assert!(Instant::now() < deadline, "the new turn was not observed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    settle_observations(&state).await;
}

#[test]
fn an_observation_counts_only_when_its_probe_ran() {
    let temp = tempfile::TempDir::new().unwrap();
    let (state, launch, _record) = claude_fixture(temp.path());
    let (context, tmux) = (&state.context, &state.tmux_bin);
    let calls = || fs::read_to_string(temp.path().join("transport-calls")).unwrap_or_default();
    let observe = |incarnation: &str, deadline| {
        prompt_receipts::reply_delivery::observe(context, tmux, CLAUDE, incarnation, deadline)
    };
    let later = Instant::now() + Duration::from_secs(120);
    {
        let _busy = crate::acquire_session_record_lock(context, CLAUDE).unwrap();
        assert!(!observe(&launch, later));
    }
    assert!(!observe(&launch, Instant::now()));
    assert!(!observe("another-runtime", later));
    assert_eq!(calls(), "");
    assert!(observe(&launch, later));
}

/// The list can show a boundary that a draft made outdated. The send reads the
/// composer itself.
#[tokio::test]
async fn an_outdated_boundary_in_the_list_is_refused_at_send() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path();
    let _budget = host_load_budget(root);
    let (state, launch, record) = claude_fixture(root);
    let state = paced(state);
    let available = observe_claude(&state, &record).await;
    let app = router(state.clone());
    fs::write(root.join("composer"), "owner draft").unwrap();
    let shown = boundary_for_session(&app, CLAUDE).await;
    assert_eq!(shown["token"], json!(available.token));

    let uri = format!("/sessions/{CLAUDE}/prompt/v2");
    let send = request(&launch, "outdated", &shown["token"]);
    let (status, response) = call(app, post_json(&uri, Some(TOKEN), send)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{response}");
    let receipt = &response["error"]["details"]["receipt"];
    assert_eq!(receipt["outcome"], "refused", "{response}");
    let composer = fs::read_to_string(root.join("composer")).unwrap();
    assert_eq!(composer, "owner draft");
    assert!(!root.join("enter-count").exists());
    settle_observations(&state).await;
}
