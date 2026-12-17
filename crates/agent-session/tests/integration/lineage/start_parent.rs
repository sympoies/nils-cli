//! `start --parent`: an operator names any parent; a managed session may name
//! only itself; a coordinator still needs a root.

use super::*;
use pretty_assertions::assert_eq;

#[test]
fn start_parent_names_any_session_for_an_operator_and_only_itself_for_a_managed_session() {
    let fixture = Fixture::new();
    fixture.started("pa-parent", &[], None);
    fixture.started("pa-other", &[], None);
    let parent = fixture.record("pa-parent");
    let launch = parent["runtime"]["launch_id"].as_str().unwrap().to_string();

    // An operator names the parent; nothing opened the session.
    fixture.started("pa-child", &["--parent", "pa-parent"], None);
    let child = fixture.record("pa-child");
    assert_eq!(child["lineage"]["parent"], session_ref(&parent, true));
    assert_eq!(child["lineage"]["opener"], Value::Null);
    assert_eq!(
        child["lineage"]["starter"],
        json!({"kind": "operator", "via": "cli"})
    );

    // A parent on another machine is named by its full identity.
    fixture.started(
        "pa-remote",
        &[
            "--parent",
            "far-parent",
            "--parent-machine",
            "far-host",
            "--parent-created-at",
            "2026-10-01T00:00:00Z",
        ],
        None,
    );
    assert_eq!(
        fixture.record("pa-remote")["lineage"]["parent"],
        json!({"machine": "far-host", "session_id": "far-parent", "session_created_at": "2026-10-01T00:00:00Z"})
    );

    // A coordinator never has a parent.
    let output = fixture.start(
        "pa-coordinator",
        &["--parent", "pa-parent", "--role", "coordinator"],
        None,
    );
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "role-requires-root");

    // A managed session may name only itself.
    let output = fixture.start(
        "pa-managed",
        &["--parent", "pa-other"],
        Some(("pa-parent", launch.as_str())),
    );
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-set-parent-forbidden");
    assert!(
        !Path::new(&fixture.state)
            .join("sessions/pa-managed")
            .exists()
    );
    fixture.started(
        "pa-self",
        &["--parent", "pa-parent"],
        Some(("pa-parent", launch.as_str())),
    );
    let own = fixture.record("pa-self");
    assert_eq!(own["lineage"]["parent"], session_ref(&parent, true));
    assert_eq!(own["lineage"]["opener"], session_ref(&parent, true));

    // --parent and --no-parent contradict each other.
    let output = fixture.start("pa-both", &["--parent", "pa-parent", "--no-parent"], None);
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
}
