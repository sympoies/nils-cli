//! Reviewed consumer prompt hooks behind the trusted Codex dispatcher (#5787).
//!
//! The synthetic consumer writes one receipt per run into a fixture directory,
//! so each test counts real executions instead of trusting reported state.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use nils_test_support::cmd::CmdOutput;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use support::Fixture;

const MARKER: &str = "AGENT_RUNTIME_PROMPT_CONSUMER";
/// Spacing and key order differ from any re-serialization of the same JSON.
const PROMPT: &str = "{ \"prompt\" : \"prompt-sentinel\",\n  \"hook_event_name\":\"UserPromptSubmit\", \"session_id\":\"provider-thread\", \"turn_id\":\"turn-1\" }";
const ALLOW: &str = r#"capability = { id = "decision.allow.v1", reason_code = "fixture-allowed" }"#;
const CONSUMER: &str = "#!/bin/sh\numask 077\nreceipt=$(mktemp \"$1/receipt.XXXXXX\")\ncat > \"$receipt\"\nprintf '%s' \"$2\" > \"$1/argument\"\necho consumer-output\necho consumer-diagnostic >&2\n";

fn policy(events: &str, capability: &str) -> String {
    format!(
        r#"schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2027.01.03.1"

[[rules]]
id = "fixture.prompt"
products = ["codex", "claude"]
events = [{events}]
priority = 10
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
{capability}
"#
    )
}

struct Host {
    fixture: Fixture,
}

struct Consumer {
    name: &'static str,
    path: PathBuf,
    receipts: PathBuf,
}

impl Host {
    fn new() -> Self {
        Self::with_policy(&policy("\"UserPromptSubmit\", \"Stop\"", ALLOW))
    }

    fn with_policy(policy: &str) -> Self {
        let host = Self {
            fixture: Fixture::new(policy),
        };
        data(&host.fixture.run(&["validate", "--format", "json"], None));
        host.session("selected", json!({ MARKER: "on" }));
        host.session("plain", json!({}));
        host
    }

    fn session(&self, id: &str, launch_env: Value) {
        self.write_session(
            id,
            json!({
                "schema_version": "agent-session.session.v1",
                "id": id,
                "agent": "codex",
                "coordination_mode": "advisory",
                "runtime": {"launch_id": format!("{id}-runtime")},
                "launch_env": launch_env,
            }),
        );
    }

    fn write_session(&self, id: &str, record: Value) {
        let directory = self.fixture.session_state.join("sessions").join(id);
        fs::create_dir_all(&directory).expect("session directory");
        let path = directory.join("session.json");
        fs::write(&path, record.to_string()).expect("session record");
        Fixture::set_private(&path);
    }

    fn consumer(&self, name: &'static str) -> Consumer {
        self.consumer_with(name, CONSUMER)
    }

    fn consumer_with(&self, name: &'static str, body: &str) -> Consumer {
        let directory = self.fixture.root.join("consumers").join(name);
        let receipts = directory.join("receipts");
        fs::create_dir_all(&receipts).expect("receipt directory");
        let path = directory.join("hook");
        write_executable(&path, body);
        Consumer {
            name,
            path,
            receipts,
        }
    }

    fn setup(&self, consumer: &Consumer, extra: &[&str]) -> CmdOutput {
        let receipts = consumer.receipts.to_str().expect("UTF-8");
        let select = format!("{MARKER}=on");
        let mut args = vec![
            "setup",
            "--product",
            "codex",
            "--consumer",
            consumer.name,
            "--consumer-command",
            consumer.path.to_str().expect("UTF-8"),
            "--consumer-arg",
            receipts,
            "--consumer-arg",
            "$(touch injected); --literal",
            "--consumer-select",
            &select,
            "--format",
            "json",
        ];
        args.extend(extra);
        self.fixture.run(&args, None)
    }

    /// Preview, then apply with the reviewed digest. Returns the apply output.
    fn register(&self, consumer: &Consumer) -> CmdOutput {
        let digest = plan_digest(&self.setup(consumer, &["--dry-run"]));
        self.setup(consumer, &["--apply", "--expected-plan-digest", &digest])
    }

    fn remove(&self, name: &str, extra: &[&str]) -> CmdOutput {
        let mut args = vec![
            "setup",
            "--product",
            "codex",
            "--consumer",
            name,
            "--remove",
            "--format",
            "json",
        ];
        args.extend(extra);
        self.fixture.run(&args, None)
    }

    fn ordinary_setup(&self, extra: &[&str]) -> CmdOutput {
        let mut args = vec!["setup", "--product", "codex", "--format", "json"];
        args.extend(extra);
        self.fixture.run(&args, None)
    }

    fn prompt(&self, session: &str) -> CmdOutput {
        self.prompt_with(session, PROMPT, &[])
    }

    fn prompt_with(&self, session: &str, payload: &str, env: &[(&str, &str)]) -> CmdOutput {
        let runtime = format!("{session}-runtime");
        let mut all = vec![
            ("AGENT_SESSION_ID", session),
            ("AGENT_SESSION_RUNTIME_ID", runtime.as_str()),
        ];
        all.extend(env);
        self.fixture.run_with_env(
            &["dispatch", "--product", "codex", "--trace"],
            Some(payload),
            &all,
        )
    }

    fn codex_config(&self) -> PathBuf {
        self.fixture.home.join(".codex/config.toml")
    }

    fn registry(&self) -> PathBuf {
        self.fixture
            .state_home
            .join("agent-hook/consumer-hooks.json")
    }
}

impl Consumer {
    fn receipts(&self) -> Vec<String> {
        let mut receipts = fs::read_dir(&self.receipts)
            .expect("receipts")
            .map(|entry| entry.expect("receipt").path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("receipt."))
            })
            .map(|path| fs::read_to_string(path).expect("receipt"))
            .collect::<Vec<_>>();
        receipts.sort();
        receipts
    }

    fn runs(&self) -> usize {
        self.receipts().len()
    }
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("consumer");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).expect("consumer mode");
}

fn envelope(output: &CmdOutput) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
}

fn data(output: &CmdOutput) -> Value {
    assert_eq!(output.code, 0, "{}", output.stdout_text());
    envelope(output)["data"].clone()
}

fn plan_digest(output: &CmdOutput) -> String {
    envelope(output)["data"]["plan_digest"]
        .as_str()
        .unwrap_or("sha256:missing")
        .to_string()
}

fn error_code(output: &CmdOutput) -> String {
    assert_ne!(output.code, 0, "{}", output.stdout_text());
    envelope(output)["error"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// Every file below `root` with its bytes.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).expect("directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(&path).expect("file"));
            }
        }
    }
    files
}

#[test]
fn a_selected_session_delivers_the_original_prompt_exactly_once() {
    let host = Host::new();
    let consumer = host.consumer("ledger");

    let applied = host.register(&consumer);
    let first = host.prompt("selected");

    assert_eq!(
        consumer.receipts(),
        [PROMPT],
        "the registered consumer must receive the original prompt payload once"
    );
    assert_eq!(
        fs::read_to_string(consumer.receipts.join("argument")).expect("argument"),
        "$(touch injected); --literal"
    );
    assert!(!host.fixture.root.join("injected").exists());
    let applied = data(&applied);
    assert_eq!(applied["changed"], true);
    assert_eq!(applied["registration"]["event"], "UserPromptSubmit");

    // A restart gives the provider a new process and the session a new runtime.
    host.write_session(
        "selected",
        json!({
            "schema_version": "agent-session.session.v1",
            "id": "selected",
            "agent": "codex",
            "runtime": {"launch_id": "restarted"},
            "launch_env": {MARKER: "on"},
        }),
    );
    let second = host.prompt_with(
        "selected",
        PROMPT,
        &[("AGENT_SESSION_RUNTIME_ID", "restarted")],
    );
    assert_eq!(consumer.runs(), 2, "one delivery for each prompt");

    // The consumer observes. Its output never reaches the provider.
    let unselected = host.prompt("plain");
    for output in [&first, &second] {
        assert_eq!(output.code, 0);
        assert_eq!(output.stdout_text(), unselected.stdout_text());
        assert_eq!(output.stderr_text(), "");
    }
}

#[test]
fn only_sessions_launched_with_the_reviewed_selector_run_the_consumer() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    data(&host.register(&consumer));
    host.session("other-value", json!({ MARKER: "off" }));
    host.write_session(
        "other-provider",
        json!({
            "schema_version": "agent-session.session.v1",
            "id": "other-provider",
            "agent": "claude",
            "runtime": {"launch_id": "other-provider-runtime"},
            "launch_env": {MARKER: "on"},
        }),
    );
    let claimed = format!(
        r#"{{"hook_event_name":"UserPromptSubmit","prompt":"x","{MARKER}":"on","launch_env":{{"{MARKER}":"on"}}}}"#
    );

    for session in ["plain", "other-value", "other-provider", "absent"] {
        // An inherited variable and a payload field are not a selection.
        assert_eq!(
            host.prompt_with(session, &claimed, &[(MARKER, "on")]).code,
            0
        );
    }
    host.prompt_with(
        "selected",
        PROMPT,
        &[("AGENT_SESSION_RUNTIME_ID", "stale-runtime")],
    );
    host.fixture.run_with_env(
        &["dispatch", "--product", "codex"],
        Some(PROMPT),
        &[(MARKER, "on")],
    );
    host.prompt_with(
        "selected",
        r#"{"hook_event_name":"Stop","session_id":"provider-thread"}"#,
        &[],
    );
    assert_eq!(consumer.runs(), 0, "no unselected delivery may run it");

    std::thread::scope(|scope| {
        for session in ["selected", "plain", "selected", "plain"] {
            let host = &host;
            scope.spawn(move || assert_eq!(host.prompt(session).code, 0));
        }
    });
    assert_eq!(consumer.receipts(), [PROMPT, PROMPT]);
}

#[test]
fn a_changed_consumer_does_not_run_until_it_is_registered_again() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    data(&host.register(&consumer));
    host.prompt("selected");
    assert_eq!(consumer.runs(), 1);

    let changed = format!("{CONSUMER}# new release\n");
    write_executable(&consumer.path, &changed);
    assert_eq!(host.prompt("selected").code, 0);
    assert_eq!(consumer.runs(), 1, "changed bytes at the approved path");
    let preview = data(&host.setup(&consumer, &["--dry-run"]));
    assert_eq!(preview["status"], "changed");
    data(&host.register(&consumer));
    host.prompt("selected");
    assert_eq!(consumer.runs(), 2, "a reviewed replacement runs again");

    // The same bytes through a symlink are a different file to approve.
    let moved = consumer.path.with_file_name("moved");
    fs::rename(&consumer.path, &moved).expect("move consumer");
    symlink(&moved, &consumer.path).expect("substitute symlink");
    host.prompt("selected");
    assert_eq!(consumer.runs(), 2, "symlink substitution");
    fs::remove_file(&consumer.path).expect("remove symlink");
    fs::rename(&moved, &consumer.path).expect("restore consumer");

    fs::set_permissions(&consumer.path, fs::Permissions::from_mode(0o770)).expect("mode");
    host.prompt("selected");
    assert_eq!(consumer.runs(), 2, "group-writable executable");
    fs::set_permissions(&consumer.path, fs::Permissions::from_mode(0o700)).expect("mode");

    let registry = fs::read_to_string(host.registry()).expect("registry");
    let edited = registry.replace("--literal", "--altered");
    assert_ne!(edited, registry);
    fs::write(host.registry(), edited).expect("edit arguments");
    host.prompt("selected");
    assert_eq!(consumer.runs(), 2, "arguments altered outside setup");

    fs::write(host.registry(), registry).expect("restore registry");
    host.prompt("selected");
    assert_eq!(consumer.runs(), 3, "the unchanged approval still runs");
}

#[test]
fn registration_needs_the_exact_reviewed_plan_and_previews_write_nothing() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    let before = tree(&host.fixture.root);

    let preview = data(&host.setup(&consumer, &["--dry-run"]));
    assert_eq!(preview["status"], "missing");
    assert_eq!(preview["would_change"], true);
    assert_eq!(preview["apply_allowed"], false);
    assert_eq!(
        preview["registration"]["executable_digest"],
        support::sha256(CONSUMER.as_bytes())
    );
    assert_eq!(
        error_code(&host.setup(&consumer, &["--apply"])),
        "setup-plan-digest-required"
    );
    let digest = plan_digest(&host.setup(&consumer, &["--dry-run"]));
    write_executable(&consumer.path, &format!("{CONSUMER}# swapped\n"));
    assert_eq!(
        error_code(&host.setup(&consumer, &["--apply", "--expected-plan-digest", &digest])),
        "setup-plan-digest-mismatch"
    );
    write_executable(&consumer.path, CONSUMER);
    let mut after = tree(&host.fixture.root);
    after.remove(&host.fixture.state_home.join("agent-hook/setup.lock"));
    assert_eq!(after, before, "refused and previewed plans write nothing");

    // A plan reviewed before another registration landed is stale.
    let other = host.consumer("mirror");
    data(&host.register(&other));
    assert_eq!(
        error_code(&host.setup(&consumer, &["--apply", "--expected-plan-digest", &digest])),
        "setup-plan-digest-mismatch"
    );
    host.prompt("selected");
    assert_eq!((consumer.runs(), other.runs()), (0, 1));
}

#[test]
fn ordinary_setup_neither_drops_nor_approves_a_registration() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    data(&host.ordinary_setup(&["--apply"]));
    let provider = fs::read(host.codex_config()).expect("provider config");
    data(&host.register(&consumer));
    assert_eq!(
        fs::read(host.codex_config()).expect("provider config"),
        provider,
        "native trust covers the unchanged dispatcher, so registration must not touch it"
    );
    let registry = fs::read(host.registry()).expect("registry");

    data(&host.ordinary_setup(&["--apply"]));
    data(&host.ordinary_setup(&["--repair"]));
    // A lost provider config is the state a launch repair restores.
    fs::remove_file(host.codex_config()).expect("lose provider config");
    data(&host.ordinary_setup(&["--repair"]));
    assert_eq!(
        fs::read(host.codex_config()).expect("repaired config"),
        provider
    );
    let repeated = data(&host.register(&consumer));
    assert_eq!(repeated["status"], "registered");
    assert_eq!(repeated["changed"], false);
    assert_eq!(fs::read(host.registry()).expect("registry"), registry);
    host.prompt("selected");
    assert_eq!(consumer.runs(), 1, "no duplicate delivery");

    write_executable(&consumer.path, &format!("{CONSUMER}# unreviewed\n"));
    data(&host.ordinary_setup(&["--repair"]));
    data(&host.ordinary_setup(&["--apply"]));
    host.prompt("selected");
    assert_eq!(consumer.runs(), 1, "ordinary setup approved new content");
}

#[test]
fn removal_affects_only_the_named_registration() {
    let host = Host::new();
    let codex = host.codex_config();
    fs::create_dir_all(codex.parent().expect("parent")).expect("codex directory");
    fs::write(
        &codex,
        "notify = [\"/usr/bin/true\", \"user-notify\"]\n\n[[hooks.UserPromptSubmit]]\n[[hooks.UserPromptSubmit.hooks]]\ntype = \"command\"\ncommand = \"foreign-hook\"\n",
    )
    .expect("foreign config");
    Fixture::set_private(&codex);
    let digest = plan_digest(&host.ordinary_setup(&["--dry-run"]));
    data(&host.ordinary_setup(&["--apply", "--expected-plan-digest", &digest]));
    let provider = fs::read(&codex).expect("provider config");
    let (kept, dropped) = (host.consumer("kept"), host.consumer("dropped"));
    data(&host.register(&kept));
    data(&host.register(&dropped));
    fs::remove_file(&dropped.path).expect("uninstalled consumer");

    let preview = data(&host.remove("dropped", &["--dry-run"]));
    assert_eq!(preview["action"], "remove-dry-run");
    assert_eq!(preview["status"], "changed");
    assert_eq!(
        error_code(&host.remove("dropped", &[])),
        "setup-plan-digest-required"
    );
    let digest = preview["plan_digest"].as_str().expect("digest");
    data(&host.remove("dropped", &["--expected-plan-digest", digest]));
    assert_eq!(
        error_code(&host.remove("dropped", &["--expected-plan-digest", digest])),
        "setup-plan-digest-mismatch"
    );
    write_executable(&dropped.path, CONSUMER);
    host.prompt("selected");
    assert_eq!((kept.runs(), dropped.runs()), (1, 0));
    assert_eq!(fs::read(&codex).expect("provider config"), provider);

    let digest = plan_digest(&host.remove("kept", &["--dry-run"]));
    data(&host.remove("kept", &["--expected-plan-digest", &digest]));
    host.prompt("selected");
    assert_eq!(kept.runs(), 1);
    assert!(!host.registry().exists(), "the last removal leaves no file");
}

#[test]
fn a_consumer_cannot_change_the_decision_and_never_sees_a_blocked_prompt() {
    let host = Host::with_policy(&policy(
        "\"UserPromptSubmit\"",
        r#"capability = { id = "decision.block.v1", reason_code = "fixture-blocked", message = "blocked" }"#,
    ));
    let consumer = host.consumer("ledger");
    data(&host.register(&consumer));
    let blocked = host.prompt("selected");
    assert!(blocked.stdout_text().contains("fixture-blocked"));
    assert_eq!(consumer.runs(), 0);

    let host = Host::new();
    let plain = host.prompt("plain").stdout_text();
    let denying = host.consumer_with(
        "denying",
        "#!/bin/sh\ncat > \"$1/receipt.denied\"\necho '{\"decision\":\"block\"}'\nexit 2\n",
    );
    let hanging = host.consumer_with(
        "hanging",
        "#!/bin/sh\ncat > \"$1/receipt.hung\"\nexec sleep 30\n",
    );
    data(&host.register(&denying));
    data(&host.register(&hanging));
    let output = host.prompt_with(
        "selected",
        PROMPT,
        &[("AGENT_HOOK_HANDLER_TIMEOUT_MS", "1500")],
    );
    assert_eq!((denying.runs(), hanging.runs()), (1, 1));
    assert_eq!((output.code, output.stdout_text()), (0, plain));
}

#[test]
fn prompt_text_stays_out_of_setup_output_diagnostics_and_traces() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    let mut visible = host.register(&consumer).stdout_text();
    host.prompt("selected");
    write_executable(&consumer.path, &format!("{CONSUMER}# changed\n"));
    host.prompt("selected");
    visible.push_str(&host.setup(&consumer, &["--dry-run"]).stdout_text());
    assert_eq!(consumer.runs(), 1);
    assert!(!visible.contains("prompt-sentinel"));

    let mut diagnostics = String::new();
    for root in [&host.fixture.state_home, &host.fixture.session_state] {
        for bytes in tree(root).into_values() {
            diagnostics.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    assert!(!diagnostics.contains("prompt-sentinel"));
    for code in ["consumer-hook-delivered", "consumer-hook-changed"] {
        assert!(diagnostics.contains(code), "missing diagnostic {code}");
    }
}

#[test]
fn unsafe_or_undeliverable_registrations_are_refused() {
    let host = Host::new();
    let consumer = host.consumer("ledger");
    let link = consumer.path.with_file_name("link");
    symlink(&consumer.path, &link).expect("symlink");
    let path = consumer.path.to_str().expect("UTF-8");
    let select = "AGENT_RUNTIME_PROMPT_CONSUMER=on";
    for (product, name, command, selector, code) in [
        (
            "claude",
            "ledger",
            path,
            select,
            "consumer-product-unsupported",
        ),
        ("codex", "Led ger", path, select, "consumer-name-invalid"),
        (
            "codex",
            "ledger",
            "hook",
            select,
            "consumer-command-untrusted",
        ),
        (
            "codex",
            "ledger",
            link.to_str().expect("UTF-8"),
            select,
            "consumer-command-untrusted",
        ),
        (
            "codex",
            "ledger",
            path,
            "PATH=on",
            "consumer-select-invalid",
        ),
        (
            "codex",
            "ledger",
            path,
            "AGENT_RUNTIME_PROMPT_CONSUMER=",
            "consumer-select-invalid",
        ),
    ] {
        let output = host.fixture.run(
            &[
                "setup",
                "--product",
                product,
                "--consumer",
                name,
                "--consumer-command",
                command,
                "--consumer-select",
                selector,
                "--dry-run",
                "--format",
                "json",
            ],
            None,
        );
        assert_eq!(error_code(&output), code);
    }

    // Without a managed prompt dispatcher the consumer could never run.
    let host = Host::with_policy(&policy("\"Stop\"", ALLOW));
    let consumer = host.consumer("ledger");
    assert_eq!(
        error_code(&host.setup(&consumer, &["--dry-run"])),
        "consumer-dispatcher-unavailable"
    );
}
