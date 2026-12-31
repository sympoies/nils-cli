//! Scale expensive fixtures in ordinary checks. Linux nightly and direct
//! release validation exercise the original time and size boundaries.

pub fn full_test_boundaries() -> bool {
    cfg!(target_os = "linux") && full_event(std::env::var("GITHUB_EVENT_NAME").ok().as_deref())
}

fn full_event(event: Option<&str>) -> bool {
    !matches!(event, None | Some("pull_request" | "merge_group"))
}

#[test]
fn full_boundaries_cover_direct_releases_and_new_events() {
    for event in [None, Some("pull_request"), Some("merge_group")] {
        assert!(!full_event(event), "{event:?}");
    }
    for event in ["push", "workflow_dispatch", "schedule", "future_event"] {
        assert!(full_event(Some(event)), "{event}");
    }
}
