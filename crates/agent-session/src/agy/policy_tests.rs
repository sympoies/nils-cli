//! Env channel, configuration admission and the approval policy against a
//! scripted stdio provider.

use std::fs;

use nils_test_support::EnvGuard;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::Digest;

use super::turn_tests::{Harness, harness_with};
use super::wake::Outcome;
use super::wake_tests::{PROVIDER, permission_request, queue_wake, replies, wake};

const PRINCIPAL: &str = "synthetic-principal";

/// The provider records the environment it was started with.
fn probing_provider() -> String {
    PROVIDER.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\nprintenv FORGE_IDENTITY_PRINCIPAL > env-principal\nenv | cut -d= -f1 | sort > env-names\n",
        1,
    )
}

/// The agy self-update opt-out and an unrelated inherited name that must not
/// survive the cleared child environment (#5222).
const AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";
const INHERITED_CANARY: &str = "AGY_CLI_SYNTHETIC_CANARY";

/// The provider records the auto-update switch it was started with, on the
/// launcher's version probe and again on the ACP run the bridge spawns.
fn auto_update_provider() -> String {
    PROVIDER.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\ncase \"$*\" in\n  --version) printf '%s\\n' \"${AGY_CLI_DISABLE_AUTO_UPDATE-<unset>}\" > version-switch;;\n  \"acp --stdio\") printf '%s\\n' \"${AGY_CLI_DISABLE_AUTO_UPDATE-<unset>}\" > acp-switch; env | cut -d= -f1 | sort > env-names;;\nesac\n",
        1,
    )
}

/// Start one managed agy session carrying `value` for the auto-update switch,
/// or no value at all, and report what the agy children recorded. An unrelated
/// inherited name rides along in both runs so its absence is the comparison.
fn observed_auto_update(value: Option<&str>) -> (String, String, Vec<String>) {
    let h = harness_with(&auto_update_provider());
    let _switch = match value {
        Some(value) => EnvGuard::set(&h.lock, AUTO_UPDATE_ENV, value),
        None => EnvGuard::remove(&h.lock, AUTO_UPDATE_ENV),
    };
    let _canary = EnvGuard::set(&h.lock, INHERITED_CANARY, "synthetic-canary-value");
    h.start_idle("agy-auto-update");
    h.wait_file("env-names");
    let recorded = |name: &str| {
        fs::read_to_string(h.root.join(name))
            .unwrap()
            .trim()
            .to_string()
    };
    let names = fs::read_to_string(h.root.join("env-names"))
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    (recorded("version-switch"), recorded("acp-switch"), names)
}

#[test]
fn the_agy_auto_update_switch_reaches_every_agy_child_and_nothing_else() {
    let (version, provider, names) = observed_auto_update(Some("true"));
    assert_eq!(version, "true", "the launcher's version probe");
    assert_eq!(provider, "true", "the provider the bridge spawns");
    assert!(
        !names.iter().any(|name| name == INHERITED_CANARY),
        "an unrelated inherited variable reached the provider: {names:?}"
    );

    let (version, provider, without) = observed_auto_update(None);
    assert_eq!(version, "<unset>", "the launcher's version probe");
    assert_eq!(provider, "<unset>", "the provider the bridge spawns");
    let added: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| !without.iter().any(|seen| seen == name))
        .collect();
    assert_eq!(added, [AUTO_UPDATE_ENV]);
}

/// Bring up a tmux server that already exists when agent-session runs, so the
/// pane the bridge lands in is built from the server's environment and not
/// from this process's. The wrapper at `h.tmux.0` prepends the harness's
/// private socket, so every command here addresses this server alone.
fn seed_running_tmux_server(h: &Harness, value: Option<&str>) {
    let mut command = std::process::Command::new(&h.tmux.0);
    match value {
        Some(value) => command.env(AUTO_UPDATE_ENV, value),
        None => command.env_remove(AUTO_UPDATE_ENV),
    };
    let status = command
        .args(["new-session", "-d", "-s", "seed", "sleep", "60"])
        .status()
        .unwrap();
    assert!(status.success(), "the seed tmux server did not start");
}

/// Run one managed agy session behind a server that started earlier with
/// `seed`, while agent-session itself carries `value`, and report the switch
/// the two agy children recorded.
fn observed_behind_a_running_server(seed: Option<&str>, value: Option<&str>) -> (String, String) {
    let h = harness_with(&auto_update_provider());
    seed_running_tmux_server(&h, seed);
    let _switch = match value {
        Some(value) => EnvGuard::set(&h.lock, AUTO_UPDATE_ENV, value),
        None => EnvGuard::remove(&h.lock, AUTO_UPDATE_ENV),
    };
    h.start_idle("agy-auto-update");
    h.wait_file("env-names");
    let recorded = |name: &str| {
        fs::read_to_string(h.root.join(name))
            .unwrap()
            .trim()
            .to_string()
    };
    let observed = (recorded("version-switch"), recorded("acp-switch"));
    // The harness teardown stops only the sessions it launched, so retire the
    // seed here; the server exits once its last session is gone.
    std::process::Command::new(&h.tmux.0)
        .args(["kill-session", "-t", "seed"])
        .status()
        .unwrap();
    observed
}

/// A server that outlives the setting in both directions: the operator's
/// change reaches the provider, and a removed setting does not stay active.
#[test]
fn the_agy_auto_update_switch_tracks_the_launcher_behind_a_running_server() {
    // The upgrade case: the operator adds the switch and restarts the service,
    // but the tmux server keeps running.
    let (version, provider) = observed_behind_a_running_server(None, Some("true"));
    assert_eq!(version, "true", "the launcher's version probe");
    assert_eq!(provider, "true", "the provider behind a running server");

    // The removal case: a server started with the switch must not keep it
    // alive after the operator takes the setting away.
    let (version, provider) = observed_behind_a_running_server(Some("true"), None);
    assert_eq!(version, "<unset>", "the launcher's version probe");
    assert_eq!(provider, "<unset>", "the provider behind a running server");
}

#[test]
fn only_allowlisted_and_managed_mailbox_environment_reaches_the_provider() {
    let h = harness_with(&probing_provider());
    h.launch_with(
        "agy-env",
        &["--env", &format!("FORGE_IDENTITY_PRINCIPAL={PRINCIPAL}")],
        false,
    )
    .expect("allowlisted env is admitted");
    h.wait_file("env-names");
    assert_eq!(
        fs::read_to_string(h.root.join("env-principal"))
            .unwrap()
            .trim(),
        PRINCIPAL
    );
    let names = fs::read_to_string(h.root.join("env-names")).unwrap();
    assert_eq!(
        names
            .lines()
            .filter(|name| name.starts_with("AGENT_SESSION"))
            .collect::<Vec<_>>(),
        [
            "AGENT_SESSION_BIN",
            "AGENT_SESSION_CAPABILITY_FILE",
            "AGENT_SESSION_ID",
            "AGENT_SESSION_RUNTIME_ID",
            "AGENT_SESSION_STATE_DIR",
        ]
    );
}

#[test]
fn secret_like_and_unlisted_env_names_are_refused() {
    let h = harness_with(PROVIDER);
    for assignment in [
        "FORGE_IDENTITY_TOKEN=x",
        "FORGE_IDENTITY_SECRET=x",
        "GITHUB_TOKEN=x",
        "FORGE_OTHER=x",
    ] {
        let error = h
            .launch_with("agy-env", &["--env", assignment], false)
            .unwrap_err();
        assert_eq!(error.code(), "launch-env-key-refused", "{assignment}");
    }
}

fn audit(h: &Harness, id: &str) -> Vec<Value> {
    fs::read_to_string(
        h.context
            .state_dir
            .join(format!("agy-approvals/{id}.jsonl")),
    )
    .unwrap_or_default()
    .lines()
    .map(|line| serde_json::from_str(line).unwrap())
    .collect()
}

/// One wake whose turn asks permission for `command`; returns the reply.
fn ask(command: &str) -> (Harness, Value) {
    ask_with(command, |_, _| {})
}

/// Like [`ask`], with the request edited first. The edit also gets the
/// workspace root.
fn ask_with(command: &str, edit: impl FnOnce(&mut Value, &std::path::Path)) -> (Harness, Value) {
    let h = harness_with(PROVIDER);
    h.start_idle("agy-approve");
    let mut request: Value = serde_json::from_str(&permission_request(command)).unwrap();
    edit(&mut request, &h.root);
    fs::write(h.root.join("permission-request"), request.to_string()).unwrap();
    let candidate = queue_wake(&h, "agy-approve");
    assert_eq!(wake(&h, "agy-approve", &candidate), Outcome::Submitted);
    h.wait_file("reply-ready");
    let reply = replies(&h).remove(0);
    (h, reply["result"]["outcome"].clone())
}

#[test]
fn understood_commands_are_approved_and_recorded_without_their_text() {
    for command in ["git status --short", "cargo build --quiet | tail -n 1"] {
        let (h, outcome) = ask(command);
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "allow"}),
            "{command}: {:?}",
            audit(&h, "agy-approve")
        );
        h.wait_denials("agy-approve", 0);
        let rows = audit(&h, "agy-approve");
        assert_eq!(rows.len(), 1, "{command}");
        assert_eq!(rows[0]["decision"], "approve");
        assert_eq!(rows[0]["tool_kind"], "execute");
        assert_eq!(rows[0]["reason"], "autonomous-execute");
        let digest: String = sha2::Sha256::digest(command.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(rows[0]["command_sha256"], digest);
        let raw = fs::read_to_string(h.context.state_dir.join("agy-approvals/agy-approve.jsonl"))
            .unwrap();
        assert!(
            !raw.contains("status --short") && !raw.contains("cargo build"),
            "{raw}"
        );
    }
}

/// `.agents/` content agy interprets as instructions only is admitted; the
/// entries that can run code or add tools keep the launch refused.
#[test]
fn a_workspace_agents_dir_is_admitted_only_without_executable_customizations() {
    let h = harness_with(PROVIDER);
    let agents = h.root.join(".agents");
    fs::create_dir_all(agents.join("skills/example")).unwrap();
    fs::write(agents.join("skills/example/SKILL.md"), "skill").unwrap();
    fs::write(agents.join("policy.md"), "policy").unwrap();
    fs::create_dir_all(agents.join("scripts")).unwrap();
    fs::create_dir_all(agents.join("plugins")).unwrap();
    let mut launches = 0;
    let mut launch = || {
        launches += 1;
        h.launch_with(&format!("agy-agents-{launches}"), &[], false)
    };
    launch().expect("instruction-only .agents is admitted");
    for (dir, entry) in [
        (".agents", "hooks.json"),
        (".agents", "mcp_config.json"),
        (".agents", "plugins.json"),
        (".agents", "agents.json"),
        (".agent", "hooks.json"),
        ("_agents", "mcp_config.json"),
    ] {
        let path = h.root.join(dir);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(entry), "{}").unwrap();
        let error = launch().unwrap_err();
        assert_eq!(
            error.code(),
            "agy-autonomous-config-unverified",
            "{dir}/{entry}"
        );
        fs::remove_file(path.join(entry)).unwrap();
    }
    for (dir, sub) in [(".agents", "plugins/p"), (".agents", "agents/a")] {
        let path = h.root.join(dir).join(sub);
        fs::create_dir_all(&path).unwrap();
        let error = launch().unwrap_err();
        assert_eq!(error.code(), "agy-autonomous-config-unverified", "{sub}");
        fs::remove_dir_all(h.root.join(dir).join(sub.split('/').next().unwrap())).unwrap();
    }
}

#[test]
fn nested_executable_entries_and_escaping_links_keep_the_launch_refused() {
    let h = harness_with(PROVIDER);
    let agents = h.root.join(".agents");
    fs::create_dir_all(agents.join("skills/x")).unwrap();
    fs::create_dir_all(agents.join("rules")).unwrap();
    fs::write(agents.join("skills/x/SKILL.md"), "skill").unwrap();
    // A link that stays inside the workspace is admitted.
    fs::write(h.root.join("shared.md"), "shared").unwrap();
    std::os::unix::fs::symlink(h.root.join("shared.md"), agents.join("rules/shared.md")).unwrap();
    h.launch_with("agy-nested-0", &[], false)
        .expect("a link inside the workspace is admitted");
    let outside = nils_test_support::fixture::Fixture::new();
    fs::write(outside.temp_dir().join("secret.md"), "outside").unwrap();
    for (case, setup) in [
        (
            "nested hooks",
            Box::new(|| fs::write(agents.join("skills/x/hooks.json"), "{}").unwrap())
                as Box<dyn Fn()>,
        ),
        (
            "nested mcp",
            Box::new(|| fs::write(agents.join("skills/x/mcp_config.json"), "{}").unwrap()),
        ),
        (
            "file link outside",
            Box::new(|| {
                std::os::unix::fs::symlink(
                    outside.temp_dir().join("secret.md"),
                    agents.join("rules/outside.md"),
                )
                .unwrap()
            }),
        ),
        (
            "link into a refused entry",
            Box::new(|| {
                fs::create_dir_all(h.root.join("tools")).unwrap();
                fs::write(h.root.join("tools/mcp_config.json"), "{}").unwrap();
                std::os::unix::fs::symlink(
                    h.root.join("tools/mcp_config.json"),
                    agents.join("rules/mcp.md"),
                )
                .unwrap()
            }),
        ),
        (
            "directory link outside",
            Box::new(|| {
                std::os::unix::fs::symlink(outside.temp_dir(), agents.join("skills/linked"))
                    .unwrap()
            }),
        ),
    ] {
        setup();
        let error = h.launch_with("agy-nested-1", &[], false).unwrap_err();
        assert_eq!(error.code(), "agy-autonomous-config-unverified", "{case}");
        let _ = fs::remove_file(agents.join("skills/x/hooks.json"));
        let _ = fs::remove_file(agents.join("skills/x/mcp_config.json"));
        let _ = fs::remove_file(agents.join("rules/outside.md"));
        let _ = fs::remove_file(agents.join("rules/mcp.md"));
        let _ = fs::remove_file(agents.join("skills/linked"));
    }
}

/// The provider asks for permission while the bridge is still negotiating the
/// session, before the policy would answer anything.
fn setup_asking_provider(request: &str) -> String {
    const ACK: &str = r#"printf '%s\n' '{"jsonrpc":"2.0","id":5,"result":{}}'"#;
    let ask = format!(
        "printf '%s\\n' '{}'\nIFS= read -r reply || exit 40\nprintf '%s\\n' \"$reply\" >> setup-replies\n{ACK}",
        request
    );
    assert!(PROVIDER.contains(ACK));
    PROVIDER.replacen(ACK, &ask, 1)
}

#[test]
fn a_permission_request_during_setup_is_rejected_and_audited() {
    let h = harness_with(&setup_asking_provider(&permission_request("git status")));
    h.launch_with("agy-setup", &[], false).unwrap();
    h.wait_file("setup-replies");
    let reply: Value = serde_json::from_str(
        fs::read_to_string(h.root.join("setup-replies"))
            .unwrap()
            .trim(),
    )
    .unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "reject");
    let rows = audit(&h, "agy-setup");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["decision"], "deny");
    assert_eq!(rows[0]["reason"], "setup");
    assert_eq!(rows[0]["tool_kind"], "execute");
    assert!(
        !fs::read_to_string(h.context.state_dir.join("agy-approvals/agy-setup.jsonl"))
            .unwrap()
            .contains("status")
    );
}

#[test]
fn observed_execute_metadata_is_understood() {
    let (h, outcome) = ask_with("git status", |request, _| {
        let input = &mut request["params"]["toolCall"]["rawInput"];
        input["WaitMsBeforeAsync"] = json!(500);
        input["toolSummary"] = json!("Read status");
    });
    let rows = audit(&h, "agy-approve");
    assert_eq!(
        outcome,
        json!({"outcome": "selected", "optionId": "allow"}),
        "{rows:?}"
    );
}

#[test]
fn execute_input_checks_the_directory_and_rejects_unknown_or_mistyped_fields() {
    let allow = json!({"outcome": "selected", "optionId": "allow"});
    let reject = json!({"outcome": "selected", "optionId": "reject"});
    let outcome = ask_with("git status", |request, root| {
        request["params"]["toolCall"]["rawInput"]["Cwd"] = json!(root.to_str().unwrap());
    })
    .1;
    assert_eq!(outcome, allow, "a Cwd inside the workspace is understood");
    for (case, key, value) in [
        ("directory outside", "Cwd", json!("/")),
        ("invalid wait", "WaitMsBeforeAsync", json!("500")),
        ("invalid summary", "toolSummary", json!(false)),
        ("unknown key", "Env", json!({"GIT_SSH_COMMAND": "id"})),
        ("unknown flag", "Elevated", json!(true)),
    ] {
        let (h, outcome) = ask_with("git status", |request, _| {
            request["params"]["toolCall"]["rawInput"][key] = value;
        });
        assert_eq!(outcome, reject, "{case}");
        assert_eq!(
            audit(&h, "agy-approve")[0]["reason"],
            "unexpected-input",
            "{case}"
        );
    }
}

#[test]
fn setup_write_denial_digests_only_the_input() {
    let mut request: Value = serde_json::from_str(&permission_request("")).unwrap();
    let input = json!({"Path": "/synthetic/file", "Content": "private text"});
    request["params"]["toolCall"]["kind"] = json!("edit");
    request["params"]["toolCall"]["rawInput"] = input.clone();
    let h = harness_with(&setup_asking_provider(&request.to_string()));
    h.launch_with("agy-setup", &[], false).unwrap();
    h.wait_file("setup-replies");
    let rows = audit(&h, "agy-setup");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["decision"], "deny");
    assert_eq!(row["reason"], "setup");
    assert_eq!(
        row["command_sha256"],
        sha2::Sha256::digest(input.to_string())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    assert!(!row.to_string().contains("/synthetic/file"));
    assert!(!row.to_string().contains("private text"));
}

/// agy 1.6.2 adds `NotificationTimeoutSeconds` to a command it expects to run
/// for long, such as `make test`.
#[test]
fn a_long_running_command_with_a_notification_timeout_is_approved() {
    let (h, outcome) = ask_with("make test", |request, _| {
        let input = &mut request["params"]["toolCall"]["rawInput"];
        input["NotificationTimeoutSeconds"] = json!(600);
        input["WaitMsBeforeAsync"] = json!(10000);
        input["toolSummary"] = json!("Run test suite");
        let copy = input.clone();
        request["params"]["toolCall"]["args"] = copy;
    });
    let rows = audit(&h, "agy-approve");
    assert_eq!(
        outcome,
        json!({"outcome": "selected", "optionId": "allow"}),
        "{rows:?}"
    );
    assert_eq!(rows[0]["reason"], "autonomous-execute");
}

#[test]
fn a_mistyped_notification_timeout_and_a_daemon_flag_stay_refused() {
    for (key, value) in [
        ("NotificationTimeoutSeconds", json!("600")),
        ("NotificationTimeoutSeconds", json!(-1)),
        ("NotificationTimeoutSeconds", json!(1.5)),
        ("IsDaemon", json!(false)),
    ] {
        let (h, outcome) = ask_with("make test", |request, _| {
            request["params"]["toolCall"]["rawInput"][key] = value.clone();
        });
        assert_eq!(outcome["optionId"], "reject", "{key} {value}");
        let row = audit(&h, "agy-approve").remove(0);
        assert_eq!(row["reason"], "unexpected-input", "{key} {value}");
        assert_eq!(row["refused_field"], key, "{key} {value}");
    }
}

/// agy 1.6.4 asks before `read_file` opens a path outside the workspace. A
/// rejection ends its turn.
#[test]
fn a_read_outside_the_workspace_is_approved_and_recorded_by_digest_only() {
    let input = json!({"EndLine": 20, "Path": "/synthetic-outside/note.txt", "StartLine": 1});
    let (h, outcome) = ask_with("", |request, _| {
        request["params"]["toolCall"] = json!({
            "sessionUpdate": "tool_call", "toolCallId": "t1", "name": "read_file",
            "status": "pending", "kind": "read", "title": "File ../outside/note.txt",
            "locations": [{"path": input["Path"]}],
            "args": input, "rawInput": input,
        });
    });
    let rows = audit(&h, "agy-approve");
    assert_eq!(
        outcome,
        json!({"outcome": "selected", "optionId": "allow"}),
        "{rows:?}"
    );
    h.wait_denials("agy-approve", 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["decision"], "approve");
    assert_eq!(rows[0]["reason"], "autonomous-read");
    assert_eq!(rows[0]["tool_kind"], "read");
    let digest: String = sha2::Sha256::digest(input.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(rows[0]["command_sha256"], digest);
    assert!(!rows[0].to_string().contains("synthetic-outside"));
}

/// `list` and `glance` show the last denial, and only its time, kind, reason
/// and refused field name.
#[test]
fn the_last_denial_is_listed_without_request_content() {
    let (h, _) = ask_with("make synthetic-canary", |request, _| {
        request["params"]["toolCall"]["rawInput"]["Unknown"] = json!("synthetic-canary");
    });
    let id = "agy-approve";
    let row = audit(&h, id).remove(0);
    let expected = json!({
        "at": crate::coordination::timestamp(row["at_epoch"].as_i64().unwrap()),
        "kind": "execute",
        "reason": "unexpected-input",
        "refused_field": "Unknown",
    });
    let path = h
        .context
        .state_dir
        .join(format!("agy-approvals/{id}.jsonl"));
    let mut approved = row;
    approved["decision"] = json!("approve");
    approved["reason"] = json!("autonomous-execute");
    approved["refused_field"] = Value::Null;
    let mut rows = fs::read_to_string(&path).unwrap();
    rows.push_str(&format!("{approved}\n"));
    fs::write(&path, rows).unwrap();

    let views = crate::session_views::list_sessions(&h.context, Some(&h.tmux.0)).unwrap();
    let listed = serde_json::to_value(&views[0]).unwrap();
    assert_eq!(listed["last_denial"], expected, "a later approval keeps it");
    let glance = crate::glance_session(
        &h.context,
        crate::cli::GlanceArgs {
            id: id.into(),
            tail: 40,
            tmux_bin: Some(h.tmux.0.clone()),
            format: crate::OutputFormat::Json,
        },
    )
    .unwrap();
    let text = crate::glance::render_glance_text(&glance);
    let line = format!(
        "last denial: {} execute unexpected-input (field Unknown)\n",
        expected["at"].as_str().unwrap()
    );
    assert!(text.contains(&line), "{text}");
    let glance = serde_json::to_value(&glance).unwrap();
    assert_eq!(glance["last_denial"], expected);
    assert!(!format!("{listed}{glance}").contains("synthetic-canary"));
}
