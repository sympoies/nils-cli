//! Env channel and scoped approval against a scripted stdio provider.

use std::fs;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::Digest;

use super::turn_tests::{Harness, harness_with};
use super::wake::Outcome;
use super::wake_tests::{PROVIDER, permission_request, queue_wake, replies, wake};

const PRINCIPAL: &str = "synthetic-principal";
const VALIDATION: &str = "cargo test --workspace --quiet";

mod adapter;

/// The provider records the environment it was started with.
fn probing_provider() -> String {
    PROVIDER.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\nprintenv FORGE_IDENTITY_PRINCIPAL > env-principal\nenv | cut -d= -f1 | sort > env-names\n",
        1,
    )
}

#[test]
fn the_allowlisted_env_reaches_the_provider_and_nothing_else_does() {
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
    assert!(
        !names.lines().any(|name| name.starts_with("AGENT_SESSION")),
        "{names}"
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
    fs::write(
        h.root.join("VALIDATION.toml"),
        format!("[[validation]]\ncontext = \"project-dev\"\ncommands = [\"{VALIDATION}\"]\n"),
    )
    .unwrap();
    h.start_idle("agy-approve");
    let mut request: Value = serde_json::from_str(&permission_request(command)).unwrap();
    edit(&mut request, &h.root);
    fs::write(h.root.join("permission-request"), request.to_string()).unwrap();
    let candidate = queue_wake(&h, "agy-approve");
    assert_eq!(wake(&h, "agy-approve", &candidate), Outcome::Submitted);
    h.wait_file("replies");
    let reply = replies(&h).remove(0);
    (h, reply["result"]["outcome"].clone())
}

#[test]
fn allowlisted_commands_are_approved_and_recorded_without_their_text() {
    for (command, program, subcommand) in [
        ("git status --short", "git", Some("status")),
        ("forge-cli pr view 12", "forge-cli", None),
        ("forge-cli issue view owner/repo#1", "forge-cli", None),
        (VALIDATION, "validation", None),
    ] {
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
        assert_eq!(rows[0]["program"], program);
        assert_eq!(rows[0]["subcommand"], json!(subcommand));
        let digest: String = sha2::Sha256::digest(command.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(rows[0]["command_sha256"], digest);
        let raw = fs::read_to_string(h.context.state_dir.join("agy-approvals/agy-approve.jsonl"))
            .unwrap();
        assert!(
            !raw.contains("status --short") && !raw.contains("pr view"),
            "{raw}"
        );
    }
}

#[test]
fn unlisted_commands_are_rejected_counted_and_recorded() {
    for command in [
        "cargo build",
        "git status; id",
        "rm -rf x",
        "git log #x",
        "#",
        "git status # comment",
    ] {
        let (h, outcome) = ask(command);
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "reject"}),
            "{command}"
        );
        h.wait_denials("agy-approve", 1);
        let rows = audit(&h, "agy-approve");
        assert_eq!(rows.len(), 1, "{command}");
        assert_eq!(rows[0]["decision"], "deny");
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
            "agy-restricted-config-unverified",
            "{dir}/{entry}"
        );
        fs::remove_file(path.join(entry)).unwrap();
    }
    for (dir, sub) in [(".agents", "plugins/p"), (".agents", "agents/a")] {
        let path = h.root.join(dir).join(sub);
        fs::create_dir_all(&path).unwrap();
        let error = launch().unwrap_err();
        assert_eq!(error.code(), "agy-restricted-config-unverified", "{sub}");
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
        assert_eq!(error.code(), "agy-restricted-config-unverified", "{case}");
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
    const ACK: &str = r#"printf '%s\n' '{"jsonrpc":"2.0","id":4,"result":{}}'"#;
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
fn observed_execute_input_allows_git_and_the_recipients_inbox_read() {
    for program in ["git", "agent-session"] {
        let (h, outcome) = ask_with("git status", |request, _| {
            let input = &mut request["params"]["toolCall"]["rawInput"];
            if program == "agent-session" {
                // Resolve the recipient's helper after the harness isolates its environment.
                let inbox = crate::coordination::mailbox_read_command("agy-approve");
                input["CommandLine"] = json!(inbox.expect("trusted helper"));
            }
            input["WaitMsBeforeAsync"] = json!(500);
            input["toolSummary"] = json!("Read status");
        });
        let rows = audit(&h, "agy-approve");
        assert_eq!(
            outcome,
            json!({"outcome": "selected", "optionId": "allow"}),
            "{rows:?}"
        );
        assert_eq!(rows[0]["program"], program);
    }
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
