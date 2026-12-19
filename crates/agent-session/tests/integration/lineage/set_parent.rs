//! `lineage set-parent`: only an operator or the session's current parent may
//! move it, a coordinator never gets a parent, and a move never makes a cycle
//! or a chain deeper than 64.

use super::*;
use pretty_assertions::assert_eq;

impl Fixture {
    /// `agent-session lineage set-parent <args>` as the managed session
    /// `caller`, authenticated by its capability, or as an operator.
    fn set_parent(&self, caller: Option<&str>, args: &[&str]) -> CmdOutput {
        let Some(caller) = caller else {
            let mut argv = vec!["lineage", "set-parent"];
            argv.extend_from_slice(args);
            return self.operator(&argv);
        };
        let mut argv = vec!["--state-dir", self.state.as_str(), "lineage", "set-parent"];
        argv.extend_from_slice(args);
        argv.extend_from_slice(&["--format", "json"]);
        let capability = crate::coordination::capability(Path::new(&self.state), caller);
        let options = CmdOptions::new()
            .with_cwd(&self.root)
            .without_ambient_managed_session_env()
            .with_env_remove_many(&["AGENT_SESSION_HOST"])
            .with_envs(&[
                ("AGENT_SESSION_MACHINE", MACHINE),
                ("AGENT_SESSION_ID", caller),
                ("AGENT_SESSION_CAPABILITY_FILE", capability.as_str()),
            ]);
        run_resolved("agent-session", &argv, &options)
    }

    fn launch_id(&self, id: &str) -> String {
        self.record(id)["runtime"]["launch_id"]
            .as_str()
            .expect("launch id")
            .to_string()
    }

    /// A stored record `id` under `parent`, written directly: a long chain
    /// needs no runtime.
    fn write_chain_record(&self, template: &Value, id: &str, parent: Option<&str>) {
        let reference = |id: &str| json!({"machine": MACHINE, "session_id": id, "session_created_at": template["created_at"]});
        let mut record = template.clone();
        record["id"] = json!(id);
        record["tmux_session"] = json!(format!("chain-{id}"));
        record.as_object_mut().expect("record").remove("runtime");
        record["lineage"]["opener"] = Value::Null;
        record["lineage"]["parent"] = parent.map_or(Value::Null, reference);
        record["lineage"]["parent_revision"] = json!(0);
        let dir = Path::new(&self.state).join("sessions").join(id);
        fs::create_dir_all(&dir).expect("session dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("session mode");
        fs::write(
            dir.join("session.json"),
            serde_json::to_vec_pretty(&record).expect("record"),
        )
        .expect("write record");
    }
}

#[test]
fn set_parent_is_limited_to_an_operator_or_the_current_parent() {
    let fixture = Fixture::new();
    fixture.started("sp-parent", &[], None);
    let parent = fixture.record("sp-parent");
    let launch = fixture.launch_id("sp-parent");
    fixture.started("sp-child", &[], Some(("sp-parent", launch.as_str())));
    fixture.started("sp-next", &[], None);
    fixture.started("sp-other", &[], None);
    let next = fixture.record("sp-next");
    let opener = fixture.record("sp-child")["lineage"]["opener"].clone();

    // A managed session that is not the child's parent cannot move it, not
    // even to itself.
    let before = fixture.record("sp-child");
    let output = fixture.set_parent(
        Some("sp-other"),
        &["sp-child", "--parent", "sp-other", "--if-revision", "0"],
    );
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-set-parent-forbidden");
    assert_eq!(fixture.record("sp-child"), before);

    // The current parent hands the child to another session.
    let output = fixture.set_parent(
        Some("sp-parent"),
        &["sp-child", "--parent", "sp-next", "--if-revision", "0"],
    );
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let body = output.stdout_json();
    assert_eq!(
        body["schema_version"],
        "cli.agent-session.lineage-set-parent.v1"
    );
    assert_eq!(body["data"]["lineage"]["parent"], session_ref(&next, true));
    assert_eq!(body["data"]["lineage"]["parent_revision"], 1);
    assert_eq!(body["data"]["lineage"]["opener"], opener);
    assert_eq!(
        fixture.record("sp-child")["lineage"],
        body["data"]["lineage"]
    );

    // The previous parent no longer may.
    let output = fixture.set_parent(
        Some("sp-parent"),
        &["sp-child", "--parent", "sp-parent", "--if-revision", "1"],
    );
    assert_eq!(error_code(&output), "lineage-set-parent-forbidden");

    // The revision fences concurrent changes.
    let output = fixture.set_parent(
        None,
        &["sp-child", "--parent", "sp-parent", "--if-revision", "0"],
    );
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-revision-conflict");
    assert_eq!(
        output.stdout_json()["error"]["details"]["current_revision"],
        1
    );

    // An operator may clear the parent; only an operator re-parents a root.
    let output = fixture.set_parent(None, &["sp-child", "--clear", "--if-revision", "1"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["lineage"]["parent"],
        Value::Null
    );
    let output = fixture.set_parent(
        Some("sp-next"),
        &["sp-child", "--parent", "sp-next", "--if-revision", "2"],
    );
    assert_eq!(error_code(&output), "lineage-set-parent-forbidden");
    let output = fixture.set_parent(
        None,
        &["sp-child", "--parent", "sp-parent", "--if-revision", "2"],
    );
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["lineage"]["parent"],
        session_ref(&parent, true)
    );
}

#[test]
fn set_parent_refuses_a_coordinator_parent_a_cycle_and_a_chain_over_64() {
    let fixture = Fixture::new();
    fixture.started("sp-coordinator", &["--role", "coordinator"], None);
    fixture.started("sp-root", &[], None);
    let launch = fixture.launch_id("sp-root");
    fixture.started("sp-leaf", &[], Some(("sp-root", launch.as_str())));

    let output = fixture.set_parent(
        None,
        &[
            "sp-coordinator",
            "--parent",
            "sp-root",
            "--if-revision",
            "0",
        ],
    );
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "role-requires-root");

    // A session cannot become its own ancestor.
    for parent in ["sp-root", "sp-leaf"] {
        let output =
            fixture.set_parent(None, &["sp-root", "--parent", parent, "--if-revision", "0"]);
        assert_eq!(output.code, 64, "{parent}: stdout={}", output.stdout_text());
        assert_eq!(error_code(&output), "lineage-invalid", "{parent}");
    }

    // d0 is a root and d{n} is n deep. The moved session keeps its own child,
    // so under d62 the child is 64 deep, and under d63 it would be 65.
    let template = fixture.record("sp-root");
    for depth in 0..64 {
        let parent = (depth > 0).then(|| format!("d{}", depth - 1));
        fixture.write_chain_record(&template, &format!("d{depth}"), parent.as_deref());
    }
    let output = fixture.set_parent(None, &["sp-root", "--parent", "d63", "--if-revision", "0"]);
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-depth-exceeded");
    let output = fixture.set_parent(None, &["sp-root", "--parent", "d62", "--if-revision", "0"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
}

#[test]
fn set_parent_names_a_remote_parent_by_machine_and_creation_time() {
    let fixture = Fixture::new();
    fixture.started("sp-remote-child", &[], None);
    // Either half of a remote identity alone is a usage error.
    for extra in [
        ["--parent-machine", "far-host"],
        ["--parent-created-at", "2026-10-01T00:00:00Z"],
    ] {
        let mut args = vec![
            "sp-remote-child",
            "--parent",
            "remote-parent",
            "--if-revision",
            "0",
        ];
        args.extend_from_slice(&extra);
        let output = fixture.set_parent(None, &args);
        assert_eq!(
            output.code,
            64,
            "{extra:?}: stdout={}",
            output.stdout_text()
        );
    }
    let output = fixture.set_parent(
        None,
        &[
            "sp-remote-child",
            "--parent",
            "remote-parent",
            "--parent-machine",
            "far-host",
            "--parent-created-at",
            "2026-10-01T00:00:00Z",
            "--if-revision",
            "0",
        ],
    );
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["lineage"]["parent"],
        json!({
            "machine": "far-host",
            "session_id": "remote-parent",
            "session_created_at": "2026-10-01T00:00:00Z",
        })
    );
}

#[test]
fn set_parent_refuses_a_caller_that_only_shares_the_parent_id() {
    let fixture = Fixture::new();
    fixture.started("sp-id-parent", &[], None);
    let launch = fixture.launch_id("sp-id-parent");
    fixture.started("sp-id-child", &[], Some(("sp-id-parent", launch.as_str())));
    // The child's parent reference keeps the caller's id but names a session
    // created at another time, so the caller is not that parent.
    let path = Path::new(&fixture.state).join("sessions/sp-id-child/session.json");
    let mut child = fixture.record("sp-id-child");
    child["lineage"]["parent"]["session_created_at"] = json!("2020-01-01T00:00:00Z");
    fs::write(&path, serde_json::to_vec_pretty(&child).expect("record")).expect("write");
    let before = fixture.record("sp-id-child");

    let output = fixture.set_parent(
        Some("sp-id-parent"),
        &["sp-id-child", "--clear", "--if-revision", "0"],
    );
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-set-parent-forbidden");
    assert_eq!(fixture.record("sp-id-child"), before);
}
