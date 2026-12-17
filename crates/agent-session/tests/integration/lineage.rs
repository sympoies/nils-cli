//! Session lineage and work references (`docs/specs/session-lineage-work-v2.md`)
//! through the CLI: a start inside a managed session records it as parent and
//! inherits its program and issues.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use nils_test_support::cmd::{CmdOptions, CmdOutput, run_resolved};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};

use super::cli::{fake_agent, fake_tmux};

const MACHINE: &str = "lineage-host";

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    state: String,
    cwd: String,
    tmux: String,
    codex: String,
    tmux_log: String,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let root = tmp.path().to_path_buf();
        let cwd = root.join("repo");
        fs::create_dir_all(&cwd).expect("cwd");
        let (tmux, tmux_log) = fake_tmux(&root);
        let codex = fake_agent(&root, "codex");
        Self {
            state: root.join("state").to_string_lossy().to_string(),
            cwd: cwd.to_string_lossy().to_string(),
            tmux: tmux.to_string_lossy().to_string(),
            codex: codex.to_string_lossy().to_string(),
            tmux_log: tmux_log.to_string_lossy().to_string(),
            root,
            _tmp: tmp,
        }
    }

    /// `agent-session start` with `args`, as the managed session `caller`
    /// (`(AGENT_SESSION_ID, AGENT_SESSION_RUNTIME_ID)`) or from a plain shell.
    fn start(&self, id: &str, args: &[&str], caller: Option<(&str, &str)>) -> CmdOutput {
        let mut start_args = vec!["--paste-delay-ms", "0"];
        start_args.extend_from_slice(args);
        self.launch("start", id, &start_args, caller)
    }

    /// `agent-session <command>` (`start` or `run`) for session `id`.
    fn launch(
        &self,
        command: &str,
        id: &str,
        args: &[&str],
        caller: Option<(&str, &str)>,
    ) -> CmdOutput {
        let mut argv = vec![
            "--state-dir",
            &self.state,
            command,
            "--agent",
            "codex",
            "--id",
            id,
            "--cwd",
            &self.cwd,
            "--tmux-bin",
            &self.tmux,
            "--agent-bin",
            &self.codex,
            "--format",
            "json",
        ];
        argv.extend_from_slice(args);
        let mut envs = vec![
            ("AGENT_SESSION_FAKE_TMUX_LOG", self.tmux_log.as_str()),
            ("AGENT_SESSION_MACHINE", MACHINE),
            // The fake agent never shows a composer, so start would otherwise
            // observe the full default capture window.
            ("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "25"),
        ];
        if let Some((session, runtime)) = caller {
            envs.push(("AGENT_SESSION_ID", session));
            envs.push(("AGENT_SESSION_RUNTIME_ID", runtime));
        }
        let options = CmdOptions::new()
            .with_cwd(&self.root)
            .without_ambient_managed_session_env()
            .with_env_remove_many(&["AGENT_SESSION_HOST"])
            .with_envs(&envs)
            .with_env(
                "AGENT_SESSION_RULES_FILE",
                &self.root.join("rules.json").to_string_lossy(),
            );
        run_resolved("agent-session", &argv, &options)
    }

    fn record(&self, id: &str) -> Value {
        let path = Path::new(&self.state)
            .join("sessions")
            .join(id)
            .join("session.json");
        serde_json::from_slice(&fs::read(path).expect("session record")).expect("record json")
    }

    fn started(&self, id: &str, args: &[&str], caller: Option<(&str, &str)>) -> Value {
        let output = self.start(id, args, caller);
        assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
        assert_eq!(output.stderr_text(), "");
        output.stdout_json()["data"].clone()
    }
}

fn session_ref(record: &Value, incarnation: bool) -> Value {
    let mut value = json!({
        "machine": MACHINE,
        "session_id": record["id"],
        "session_created_at": record["created_at"],
    });
    if incarnation {
        value["session_incarnation"] = record["runtime"]["launch_id"].clone();
    }
    value
}

fn github(repository: &str, number: u64) -> Value {
    json!({"provider": "github", "repository": repository, "number": number})
}

#[test]
fn start_records_the_calling_session_as_parent_and_inherits_its_work() {
    let fixture = Fixture::new();
    let root_view = fixture.started(
        "lineage-root",
        &[
            "--program",
            "example-org/program-tracker#44",
            "--issue",
            "sympoies/nils-cli#2032",
        ],
        None,
    );
    let root = fixture.record("lineage-root");
    assert_eq!(
        root["lineage"],
        json!({
            "schema_version": "agent-session.session-lineage.v2",
            "machine": MACHINE,
            "opener": null,
            "parent": null,
            "parent_revision": 0,
            "starter": {"kind": "operator", "via": "cli"},
            "budget": null,
        })
    );
    let root_work = json!({
        "program": github("example-org/program-tracker", 44),
        "issues": [github("sympoies/nils-cli", 2032)],
        "inherited": false,
        "revision": 1,
    });
    assert_eq!(root["work"], root_work);
    assert_eq!(
        (&root_view["lineage"], &root_view["work"]),
        (&root["lineage"], &root_work)
    );

    let root_launch = root["runtime"]["launch_id"].as_str().unwrap().to_string();
    fixture.started(
        "lineage-child",
        &[],
        Some(("lineage-root", root_launch.as_str())),
    );
    let child = fixture.record("lineage-child");
    assert_eq!(
        child["lineage"],
        json!({
            "schema_version": "agent-session.session-lineage.v2",
            "machine": MACHINE,
            "opener": session_ref(&root, true),
            "parent": session_ref(&root, true),
            "parent_revision": 0,
            "starter": {"kind": "session", "via": "cli"},
            "budget": null,
        })
    );
    assert_eq!(
        child["work"],
        json!({
            "program": github("example-org/program-tracker", 44),
            "issues": [github("sympoies/nils-cli", 2032)],
            "inherited": true,
            "revision": 1,
        })
    );

    // A grandchild names its own opener and replaces only the dimension it names.
    let child_launch = child["runtime"]["launch_id"].as_str().unwrap().to_string();
    fixture.started(
        "lineage-grandchild",
        &["--issue", "sympoies/nils-cli#2040"],
        Some(("lineage-child", child_launch.as_str())),
    );
    let grandchild = fixture.record("lineage-grandchild");
    assert_eq!(grandchild["lineage"]["parent"], session_ref(&child, true));
    assert_eq!(grandchild["lineage"]["opener"], session_ref(&child, true));
    assert_eq!(
        grandchild["work"],
        json!({
            "program": github("example-org/program-tracker", 44),
            "issues": [github("sympoies/nils-cli", 2040)],
            "inherited": false,
            "revision": 1,
        })
    );

    // --no-parent starts an intentional new root; --no-inherit-work drops
    // the parent's references.
    fixture.started(
        "lineage-new-root",
        &["--no-parent"],
        Some(("lineage-child", child_launch.as_str())),
    );
    let new_root = fixture.record("lineage-new-root");
    assert_eq!(new_root["lineage"]["parent"], Value::Null);
    assert_eq!(new_root["lineage"]["opener"], Value::Null);
    assert_eq!(new_root["lineage"]["starter"]["kind"], "operator");
    assert!(new_root.get("work").is_none(), "{new_root}");
    fixture.started(
        "lineage-no-work",
        &["--no-inherit-work"],
        Some(("lineage-child", child_launch.as_str())),
    );
    let no_work = fixture.record("lineage-no-work");
    assert_eq!(no_work["lineage"]["parent"], session_ref(&child, true));
    assert!(no_work.get("work").is_none(), "{no_work}");
}

#[test]
fn run_records_the_calling_session_as_parent_like_start() {
    let fixture = Fixture::new();
    fixture.started("run-parent", &["--issue", "sympoies/nils-cli#2032"], None);
    let parent = fixture.record("run-parent");
    let launch = parent["runtime"]["launch_id"].as_str().unwrap().to_string();
    let output = fixture.launch(
        "run",
        "run-child",
        &["--prompt", "one-shot task"],
        Some(("run-parent", launch.as_str())),
    );
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
    let child = fixture.record("run-child");
    assert_eq!(child["lineage"]["parent"], session_ref(&parent, true));
    assert_eq!(child["lineage"]["opener"], session_ref(&parent, true));
    assert_eq!(
        child["lineage"]["starter"],
        json!({"kind": "session", "via": "cli"})
    );
    assert_eq!(
        child["work"],
        json!({
            "program": null,
            "issues": [github("sympoies/nils-cli", 2032)],
            "inherited": true,
            "revision": 1,
        })
    );
}

#[test]
fn a_child_reuses_the_machine_label_its_parent_was_created_under() {
    // A daemon started with `serve --machine daemon-label` on a host named otherwise
    // labels its sessions daemon-label; a start inside one keeps that label.
    let fixture = Fixture::new();
    fixture.started("label-parent", &[], None);
    let path = Path::new(&fixture.state).join("sessions/label-parent/session.json");
    let mut parent = fixture.record("label-parent");
    parent["lineage"]["machine"] = json!("daemon-label");
    fs::write(&path, serde_json::to_vec(&parent).expect("record")).expect("write record");
    let launch = parent["runtime"]["launch_id"].as_str().unwrap().to_string();
    fixture.started("label-child", &[], Some(("label-parent", launch.as_str())));
    let child = fixture.record("label-child");
    assert_eq!(child["lineage"]["machine"], "daemon-label");
    assert_eq!(child["lineage"]["parent"]["machine"], "daemon-label");
    assert_eq!(child["lineage"]["opener"]["machine"], "daemon-label");
}

#[test]
fn start_never_guesses_a_parent_that_does_not_resolve() {
    let fixture = Fixture::new();
    fixture.started("lineage-parent", &[], None);
    for (id, caller) in [
        ("lineage-stale", ("lineage-parent", "an-older-runtime")),
        ("lineage-foreign", ("not-in-this-state-dir", "whatever")),
    ] {
        let output = fixture.start(id, &[], Some(caller));
        assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
        let stderr = output.stderr_text();
        assert!(
            stderr.starts_with("warning: AGENT_SESSION_ID does not")
                && !stderr.contains(caller.0)
                && stderr.contains("starting a new root session without a parent"),
            "warning should explain the fallback without exposing the session id: {stderr}"
        );
        let record = fixture.record(id);
        assert_eq!(record["lineage"]["parent"], Value::Null, "{id}");
        assert_eq!(record["lineage"]["opener"], Value::Null, "{id}");
        assert_eq!(
            record["lineage"]["starter"],
            json!({"kind": "operator", "via": "cli"})
        );
    }
}

#[test]
fn start_rejects_free_text_and_too_many_work_references() {
    let fixture = Fixture::new();
    for args in [
        vec!["--issue", "fix the login bug"],
        vec!["--program", "example-org/program-tracker"],
        vec![
            "--issue", "a/b#1", "--issue", "a/b#2", "--issue", "a/b#3", "--issue", "a/b#4",
            "--issue", "a/b#5",
        ],
    ] {
        let output = fixture.start("lineage-refused", &args, None);
        assert_eq!(output.code, 64, "{args:?}: stdout={}", output.stdout_text());
        assert_eq!(
            output.stdout_json()["error"]["code"],
            "work-ref-invalid",
            "{args:?}"
        );
        assert!(
            !Path::new(&fixture.state)
                .join("sessions/lineage-refused")
                .exists()
        );
    }
}

impl Fixture {
    /// An operator command (no managed session in the environment).
    fn operator(&self, args: &[&str]) -> CmdOutput {
        let mut argv = vec!["--state-dir", self.state.as_str()];
        argv.extend_from_slice(args);
        argv.extend_from_slice(&["--format", "json"]);
        let options = CmdOptions::new()
            .with_cwd(&self.root)
            .without_ambient_managed_session_env()
            .with_env_remove_many(&["AGENT_SESSION_HOST"])
            .with_envs(&[("AGENT_SESSION_MACHINE", MACHINE)]);
        run_resolved("agent-session", &argv, &options)
    }
}

fn error_code(output: &CmdOutput) -> Value {
    output.stdout_json()["error"]["code"].clone()
}

#[test]
fn lineage_adopt_changes_the_parent_and_keeps_the_opener() {
    let fixture = Fixture::new();
    fixture.started("adopt-parent", &[], None);
    let parent = fixture.record("adopt-parent");
    let launch = parent["runtime"]["launch_id"].as_str().unwrap().to_string();
    fixture.started("adopt-child", &[], Some(("adopt-parent", launch.as_str())));
    fixture.started("adopt-steward", &[], None);
    let steward = fixture.record("adopt-steward");
    let opener = fixture.record("adopt-child")["lineage"]["opener"].clone();

    let output = fixture.operator(&["lineage", "adopt", "adopt-child", "--by", "adopt-steward"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let body = output.stdout_json();
    assert_eq!(body["schema_version"], "cli.agent-session.lineage-adopt.v1");
    let mut steward_ref = session_ref(&steward, true);
    assert_eq!(body["data"]["lineage"]["parent"], steward_ref);
    assert_eq!(body["data"]["lineage"]["parent_revision"], 1);
    let child = fixture.record("adopt-child");
    assert_eq!(child["lineage"]["parent"], steward_ref);
    assert_eq!(child["lineage"]["opener"], opener);
    assert_eq!(opener, session_ref(&parent, true));

    // The parent revision fences concurrent changes.
    let output = fixture.operator(&[
        "lineage",
        "adopt",
        "adopt-child",
        "--by",
        "adopt-parent",
        "--if-revision",
        "0",
    ]);
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-revision-conflict");
    assert_eq!(
        output.stdout_json()["error"]["details"]["current_revision"],
        1
    );

    // The list view carries the changed parent.
    let output = fixture.operator(&["list"]);
    let list = output.stdout_json();
    let sessions = list["data"].as_array().expect("sessions");
    let view = |id: &str| {
        sessions
            .iter()
            .find(|session| session["id"] == id)
            .unwrap_or_else(|| panic!("{id} listed"))
            .clone()
    };
    assert_eq!(view("adopt-child")["lineage"], child["lineage"]);

    // A steward on another machine is named by its full identity: machine and
    // creation time together.
    for args in [
        vec![
            "lineage",
            "adopt",
            "adopt-child",
            "--by",
            "remote-steward",
            "--by-machine",
            "far-host",
        ],
        vec![
            "lineage",
            "adopt",
            "adopt-child",
            "--by",
            "adopt-steward",
            "--by-created-at",
            "2026-10-01T00:00:00Z",
        ],
    ] {
        let output = fixture.operator(&args);
        assert_eq!(output.code, 64, "{args:?}: stdout={}", output.stdout_text());
    }
    let output = fixture.operator(&[
        "lineage",
        "adopt",
        "adopt-child",
        "--by",
        "remote-steward",
        "--by-machine",
        "far-host",
        "--by-created-at",
        "2026-10-01T00:00:00Z",
        "--if-revision",
        "1",
    ]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    steward_ref = json!({
        "machine": "far-host",
        "session_id": "remote-steward",
        "session_created_at": "2026-10-01T00:00:00Z",
    });
    assert_eq!(
        output.stdout_json()["data"]["lineage"]["parent"],
        steward_ref
    );

    // The original parent can be named again.
    let output = fixture.operator(&["lineage", "adopt", "adopt-child", "--by", "adopt-parent"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let data = &output.stdout_json()["data"];
    assert_eq!(data["lineage"]["parent"], session_ref(&parent, true));
    assert_eq!(data["lineage"]["parent_revision"], 3);

    let output = fixture.operator(&["lineage", "adopt", "adopt-child", "--by", "adopt-child"]);
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-invalid");

    // A parent cannot be adopted by its own child: that would be a loop.
    let parent_before = fixture.record("adopt-parent");
    let output = fixture.operator(&["lineage", "adopt", "adopt-parent", "--by", "adopt-child"]);
    assert_eq!(output.code, 64, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "lineage-invalid");
    assert_eq!(fixture.record("adopt-parent"), parent_before);
    // Nor through a steward: the child's steward cannot be adopted by it.
    let output = fixture.operator(&["lineage", "adopt", "adopt-child", "--by", "adopt-steward"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let output = fixture.operator(&["lineage", "adopt", "adopt-steward", "--by", "adopt-child"]);
    assert_eq!(error_code(&output), "lineage-invalid");

    // Clearing the parent makes the session a root; its opener stays.
    let output = fixture.operator(&["lineage", "adopt", "adopt-child", "--clear"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let data = &output.stdout_json()["data"];
    assert_eq!(data["lineage"]["parent"], Value::Null);
    assert_eq!(data["lineage"]["parent_revision"], 5);
    assert_eq!(data["lineage"]["opener"], opener);
}

#[test]
fn work_set_replaces_named_dimensions_under_a_revision_fence() {
    let fixture = Fixture::new();
    fixture.started("work-target", &[], None);

    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--program",
        "example-org/program-tracker#44",
        "--if-revision",
        "0",
    ]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let body = output.stdout_json();
    assert_eq!(body["schema_version"], "cli.agent-session.work-set.v1");
    assert_eq!(
        body["data"]["work"],
        json!({
            "program": github("example-org/program-tracker", 44),
            "issues": [],
            "inherited": false,
            "revision": 1,
        })
    );

    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--issue",
        "sympoies/nils-cli#2032",
        "--if-revision",
        "0",
    ]);
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "work-revision-conflict");

    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--issue",
        "sympoies/nils-cli#2032",
        "--issue",
        "sympoies/nils-cli#2033",
        "--if-revision",
        "1",
    ]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        fixture.record("work-target")["work"],
        json!({
            "program": github("example-org/program-tracker", 44),
            "issues": [github("sympoies/nils-cli", 2032), github("sympoies/nils-cli", 2033)],
            "inherited": false,
            "revision": 2,
        })
    );

    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--clear-program",
        "--if-revision",
        "2",
    ]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let work = &output.stdout_json()["data"]["work"];
    assert_eq!(
        (&work["program"], work["revision"].as_u64()),
        (&Value::Null, Some(3))
    );

    // Emptied work stays, so its revision keeps fencing later updates.
    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--clear-issues",
        "--if-revision",
        "3",
    ]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        fixture.record("work-target")["work"],
        json!({"program": null, "issues": [], "inherited": false, "revision": 4})
    );
    let output = fixture.operator(&[
        "work",
        "set",
        "work-target",
        "--program",
        "example-org/program-tracker#44",
        "--if-revision",
        "0",
    ]);
    assert_eq!(error_code(&output), "work-revision-conflict");
    assert_eq!(
        output.stdout_json()["error"]["details"]["current_revision"],
        4
    );

    for args in [
        vec!["work", "set", "work-target", "--if-revision", "4"],
        vec![
            "work",
            "set",
            "work-target",
            "--issue",
            "free text",
            "--if-revision",
            "4",
        ],
    ] {
        let output = fixture.operator(&args);
        assert_eq!(output.code, 64, "{args:?}: stdout={}", output.stdout_text());
        assert_eq!(error_code(&output), "work-ref-invalid", "{args:?}");
    }
}

#[test]
fn delete_refuses_a_session_whose_children_remain() {
    let fixture = Fixture::new();
    fixture.started("guard-parent", &[], None);
    let parent = fixture.record("guard-parent");
    let launch = parent["runtime"]["launch_id"].as_str().unwrap().to_string();
    fixture.started("guard-child", &[], Some(("guard-parent", launch.as_str())));
    fixture.started("guard-steward", &[], None);
    let child_ref = session_ref(&fixture.record("guard-child"), false);
    // Delete without a live runtime: each record proves its runtime never
    // launched, and tmux reports no such session.
    let gone_tmux = fixture.root.join("gone-tmux");
    fs::write(
        &gone_tmux,
        "#!/bin/sh\ncase \"$1\" in\n  display-message|has-session) echo \"can't find session: gone\" >&2; exit 1 ;;\n  *) exit 42 ;;\nesac\n",
    )
    .expect("gone tmux");
    fs::set_permissions(&gone_tmux, fs::Permissions::from_mode(0o755)).expect("gone tmux mode");
    // Pre-warm the fixture: the first exec of a freshly written script pays a
    // host EDR/filesystem cold-start tail that can exceed the product's bounded
    // termination-probe budget, turning the probe into verification-failed
    // (sympoies/nils-cli#2131). Exec it once here so the product's first exec
    // runs warm. The script's `display-message` path is side-effect-free and
    // exits 1 by design, which is the fixture's "session absent" answer.
    let prewarm = std::process::Command::new(&gone_tmux)
        .arg("display-message")
        .output()
        .expect("prewarm fake tmux");
    assert!(
        prewarm.status.code() == Some(1),
        "fake tmux prewarm exited unexpectedly: {prewarm:?}"
    );
    for id in ["guard-parent", "guard-child", "guard-steward"] {
        // The shared tmux fixture starts a real marker-bearing pane. Stop it
        // before modeling an absent runtime so deletion still verifies truthfully.
        let target = fixture.record(id)["tmux_session"]
            .as_str()
            .expect("tmux session")
            .to_owned();
        let pane_pid = fs::read_to_string(format!("{}.panes", fixture.tmux_log))
            .expect("pane identities")
            .lines()
            .find_map(|line| {
                let fields: Vec<_> = line.split('\t').collect();
                (fields.first() == Some(&target.as_str())).then(|| fields[3].to_owned())
            })
            .expect("owned pane PID");
        let stopped = std::process::Command::new(&fixture.tmux)
            .env("AGENT_SESSION_FAKE_TMUX_LOG", &fixture.tmux_log)
            .args(["kill-session", "-t", &target])
            .output()
            .expect("stop fixture pane");
        assert!(stopped.status.success(), "{stopped:?}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let state = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pane_pid])
                .output()
                .expect("probe stopped pane");
            let state = String::from_utf8_lossy(&state.stdout);
            if state.trim().is_empty()
                || (cfg!(target_os = "linux") && state.trim_start().starts_with('Z'))
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "pane is still live");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let path = Path::new(&fixture.state)
            .join("sessions")
            .join(id)
            .join("session.json");
        let mut record = fixture.record(id);
        record["tmux_runtime_never_launched"] = record["runtime"]["launch_id"].clone();
        fs::write(&path, serde_json::to_vec(&record).expect("record")).expect("write record");
    }
    let gone_tmux = gone_tmux.to_string_lossy().to_string();
    let delete = |id: &str, extra: &[&str]| {
        let mut args = vec!["delete", id, "--tmux-bin", gone_tmux.as_str()];
        args.extend_from_slice(extra);
        fixture.operator(&args)
    };

    let output = delete("guard-parent", &[]);
    assert_eq!(output.code, 65, "stdout={}", output.stdout_text());
    assert_eq!(error_code(&output), "session-has-live-children");
    assert_eq!(
        output.stdout_json()["error"]["details"],
        json!({"children": [child_ref], "scope": "local"})
    );
    assert!(
        Path::new(&fixture.state)
            .join("sessions/guard-parent")
            .exists()
    );

    // After the child gets a new parent, the new parent is the one guarded.
    let output = fixture.operator(&["lineage", "adopt", "guard-child", "--by", "guard-steward"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    let output = delete("guard-steward", &[]);
    assert_eq!(error_code(&output), "session-has-live-children");
    let output = delete("guard-parent", &[]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["children"],
        json!({"scope": "local", "orphaned": []})
    );

    let output = delete("guard-steward", &["--orphan-children"]);
    assert_eq!(output.code, 0, "stdout={}", output.stdout_text());
    assert_eq!(
        output.stdout_json()["data"]["children"],
        json!({"scope": "local", "orphaned": [child_ref]})
    );
}

#[test]
fn start_role_marks_a_coordinator_and_is_never_inherited() {
    let fixture = Fixture::new();
    let view = fixture.started("role-coordinator", &["--role", "coordinator"], None);
    assert_eq!(view["role"], "coordinator");
    let coordinator = fixture.record("role-coordinator");
    assert_eq!(coordinator["role"], "coordinator");

    // A plain start has no role, and a child of a coordinator does not
    // inherit it.
    let launch = coordinator["runtime"]["launch_id"]
        .as_str()
        .unwrap()
        .to_string();
    fixture.started(
        "role-child",
        &[],
        Some(("role-coordinator", launch.as_str())),
    );
    let child = fixture.record("role-child");
    assert!(child.get("role").is_none(), "{child}");
    assert_eq!(child["lineage"]["parent"]["session_id"], "role-coordinator");

    // A coordinator may also be started with a parent: succession starts one
    // with --no-parent --role coordinator.
    fixture.started(
        "role-successor",
        &["--no-parent", "--role", "coordinator"],
        Some(("role-coordinator", launch.as_str())),
    );
    let successor = fixture.record("role-successor");
    assert_eq!(successor["role"], "coordinator");
    assert_eq!(successor["lineage"]["parent"], Value::Null);

    // list exposes the role.
    let output = run_resolved(
        "agent-session",
        &["--state-dir", &fixture.state, "list", "--format", "json"],
        &CmdOptions::new()
            .with_cwd(&fixture.root)
            .without_ambient_managed_session_env()
            .with_envs(&[("AGENT_SESSION_MACHINE", MACHINE)]),
    );
    assert_eq!(output.code, 0, "stderr={}", output.stderr_text());
    let listed = output.stdout_json();
    let sessions = listed["data"].as_array().expect("sessions");
    let role_of = |id: &str| {
        sessions
            .iter()
            .find(|session| session["id"] == id)
            .map(|session| session["role"].clone())
            .expect("listed session")
    };
    assert_eq!(role_of("role-coordinator"), "coordinator");
    assert_eq!(role_of("role-child"), Value::Null);

    // A coordinator is a root: inside a managed session it needs --no-parent.
    let output = fixture.start(
        "role-parented",
        &["--role", "coordinator"],
        Some(("role-coordinator", launch.as_str())),
    );
    assert_eq!(output.code, 64, "stderr={}", output.stderr_text());
    assert_eq!(output.stdout_json()["error"]["code"], "role-requires-root");
    assert!(
        !Path::new(&fixture.state)
            .join("sessions/role-parented")
            .exists()
    );

    // Malformed role identifiers refuse.
    let output = fixture.start("role-bad", &["--role", "invalid role"], None);
    assert_eq!(output.code, 64, "stderr={}", output.stderr_text());
}

#[test]
fn forge_launch_context_is_recorded_once_and_managed_rebinding_is_refused() {
    let fixture = Fixture::new();
    fixture.started(
        "forge-root",
        &["--forge-initiator", "operator", "--role", "reviewer"],
        None,
    );
    let root = fixture.record("forge-root");
    assert_eq!(
        root["lineage"]["forge_context"],
        json!({"initiator":"operator","role":"reviewer"})
    );
    let launch = root["runtime"]["launch_id"].as_str().unwrap();
    let out = fixture.start(
        "forged-child",
        &["--no-parent", "--forge-initiator", "other-operator"],
        Some(("forge-root", launch)),
    );
    assert_eq!(out.code, 65);
    assert_eq!(
        out.stdout_json()["error"]["code"],
        "forge-initiator-rebind-forbidden"
    );
}

#[test]
fn start_persists_title_mode_and_projects_default_auto() {
    let fixture = Fixture::new();
    for (id, args, mode) in [
        ("mode-default", vec![], "auto"),
        ("mode-pinned", vec!["--title-mode", "pinned"], "pinned"),
    ] {
        let view = fixture.started(id, &args, None);
        assert_eq!(view["title_mode"], mode);
        assert_eq!(view["display_revision"], 0);
        let record = fixture.record(id);
        assert_eq!(record["title_mode"], mode);
    }
}

#[test]
fn domain_coordinator_start_requires_root_and_names_the_requested_role() {
    let fixture = Fixture::new();
    let parent = fixture.started("domain-parent", &[], None);
    let record = fixture.record("domain-parent");
    let launch = record["runtime"]["launch_id"].as_str().unwrap();
    let output = fixture.start(
        "domain-child",
        &["--role", "domain-coordinator"],
        Some(("domain-parent", launch)),
    );
    assert_eq!(output.stdout_json()["error"]["code"], "role-requires-root");
    assert_eq!(
        output.stdout_json()["error"]["message"],
        "role domain-coordinator needs a root start: use --no-parent, or a start with no parent"
    );
    assert_ne!(output.code, 0);
    assert!(
        !Path::new(&fixture.state)
            .join("sessions/domain-child")
            .exists()
    );
    let root = fixture.started(
        "domain-root",
        &["--no-parent", "--role", "domain-coordinator"],
        Some(("domain-parent", launch)),
    );
    assert_eq!(root["role"], "domain-coordinator");
    assert_eq!(root["lineage"]["parent"], Value::Null);
    assert_eq!(parent["title_mode"], "auto");
}

#[test]
fn session_started_root_keeps_the_launch_initiator_only_with_a_role() {
    use super::coordination::{capability, run_with_env, seed_brokers, write_private_json};

    let tmp = tempfile::TempDir::new().expect("tempdir");
    let state_dir = tmp.path().join("state");
    fs::create_dir(&state_dir).unwrap();
    seed_brokers(
        &state_dir,
        &[(
            "alpha",
            "incarnation-alpha",
            "alpha-private-capability-material",
        )],
    );
    let path = state_dir.join("sessions/alpha/session.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["role"] = json!("steward");
    record["lineage"] = json!({
        "schema_version":"agent-session.session-lineage.v2", "machine":"launch-source", "opener":null, "parent":null, "starter":{"kind":"operator", "via":"cli"},
        "forge_context":{"initiator":"operator", "role":"steward", "attested_role":"steward"}
    });
    write_private_json(&path, &record);
    let alpha_cap = capability(&state_dir, "alpha");
    let (tmux, tmux_log) = fake_tmux(tmp.path());
    let agent = fake_agent(tmp.path(), "codex");
    let start_root = |id: &str, role: Option<&str>| {
        let mut args = vec![
            "--state-dir",
            state_dir.to_str().unwrap(),
            "start",
            "--agent",
            "codex",
            "--id",
            id,
            "--cwd",
            tmp.path().to_str().unwrap(),
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--agent-bin",
            agent.to_str().unwrap(),
            "--paste-delay-ms",
            "0",
            "--no-parent",
            "--format",
            "json",
        ];
        if let Some(role) = role {
            args.extend(["--role", role]);
        }
        let out = run_with_env(
            tmp.path(),
            &args,
            &[
                ("AGENT_SESSION_ID", "alpha"),
                ("AGENT_SESSION_RUNTIME_ID", "incarnation-alpha"),
                ("AGENT_SESSION_CAPABILITY_FILE", &alpha_cap),
                ("AGENT_SESSION_MACHINE", "launch-source"),
                ("AGENT_SESSION_FAKE_TMUX_LOG", tmux_log.to_str().unwrap()),
                ("AGENT_SESSION_CODEX_CAPTURE_TIMEOUT_MS", "25"),
            ],
        );
        assert_eq!(out.code, 0, "{}", out.stdout_text());
        serde_json::from_slice::<Value>(
            &fs::read(state_dir.join(format!("sessions/{id}/session.json"))).unwrap(),
        )
        .unwrap()
    };
    // A role-less bound root attests a launch by a non-session launcher, so a
    // session-started role-less root carries no launch binding.
    let roleless = start_root("session-started-root", None);
    assert_eq!(roleless["lineage"]["parent"], Value::Null);
    assert_eq!(
        roleless["lineage"].get("forge_context"),
        None,
        "a session-started role-less root must not inherit the launch initiator"
    );
    let coordinator = start_root("session-started-coordinator", Some("coordinator"));
    assert_eq!(
        coordinator["lineage"]["forge_context"],
        json!({"initiator":"operator","role":"coordinator"})
    );
}

#[path = "lineage/migrate.rs"]
mod migrate;

#[path = "lineage/operator_rules.rs"]
mod operator_rules;

#[path = "lineage/role_attestation.rs"]
mod role_attestation;
