use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::Duration;

use nils_test_support::{EnvGuard, fixture::Fixture};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::{Harness, PRINCIPAL, harness_with};
use crate::agy::tests::executable;

fn git(cwd: &Path, args: &[&str]) {
    let result = Fixture::new()
        .command("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn managed_checkout(h: &mut Harness, endpoint: &str) -> Result<Value, crate::CliError> {
    let home = h.root.clone();
    let primary = home.join("primary");
    let worktree = home.join("dispatched");
    let tools = home.join("trusted-tools");
    let evidence = home.join("test-first");
    fs::create_dir(&primary).unwrap();
    fs::create_dir(&tools).unwrap();
    fs::create_dir(&evidence).unwrap();
    git(&primary, &["init", "--quiet", "-b", "main"]);
    git(
        &primary,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Fixture",
        ],
    );
    if home.join("unsafe-hooks").exists() {
        git(
            &primary,
            &[
                "config",
                "--local",
                "core.hooksPath",
                worktree.to_str().unwrap(),
            ],
        );
    }
    git(
        &primary,
        &[
            "remote",
            "add",
            "origin",
            "https://example.invalid/owner/repo.git",
        ],
    );
    git(
        &primary,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(
        &primary,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "fix/fixture-delivery",
            worktree.to_str().unwrap(),
        ],
    );

    let list = json!({
        "schema_version": "cli.git-cli.worktree.list.v1",
        "ok": true,
        "data": {
            "repo_root": primary,
            "entries": [{"path": worktree, "branch": "fix/fixture-delivery", "managed": true,
                          "bare": false, "detached": false, "prunable": null}]
        }
    });
    executable(
        &tools.join("git-cli"),
        &format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n'worktree list') printf '%s\\n' '{}' ;;\n'push --format') printf '%s\\n%s\\n' \"$PWD\" \"$FORGE_IDENTITY_PRINCIPAL\" >> invocation; [ ! -f fail-push ] && curl --silent --fail --noproxy '*' --max-time 4 '{}' ;;\n*) exit 10 ;;\nesac\n",
            list, endpoint,
        ),
    );
    executable(
        &tools.join("forge-cli"),
        r#"#!/bin/sh
case "$1 $2" in
'identity explain')
  printf '%s\n' '{"ok":true,"data":{"enforced":true,"selection":{"principal":"synthetic-principal","target":{"host":"example.invalid","repo":"owner/repo"}}}}' ;;
'pr create')
  body= evidence=
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --body-file) shift; body=$1 ;;
      --test-first-evidence) shift; evidence=$1 ;;
    esac
    shift
  done
  [ -d "$evidence" ] && [ "$(cat "$body")" = 'Synthetic PR text' ] || exit 20
  printf '%s\n' '{"ok":true,"data":{"number":17}}' ;;
'pr list') printf '%s\n' '{"ok":true,"data":{"items":[{"number":17}]}}' ;;
'pr view')
  [ "$3" = 17 ] || exit 21
  repo=owner/repo
  [ ! -f different-pr-repo ] || repo=another/repo
  printf '%s\n' '{"ok":true,"data":{"number":17,"state":"open","head":"fix/fixture-delivery","base":"main","head_repository":"'"$repo"'"}}' ;;
'pr edit'|'pr comment')
  [ "$3" = 17 ] || exit 22
  printf '%s\n' "$2" >> pr-updates ;;
*) exit 23 ;;
esac
"#,
    );
    executable(
        &tools.join("semantic-commit"),
        r#"#!/bin/sh
[ "$1" = commit ] || exit 11
message= head=
while [ "$#" -gt 0 ]; do
  case "$1" in
    --message-file) shift; message=$1 ;;
    --expect-head) shift; head=$1 ;;
  esac
  shift
done
[ "$(git rev-parse HEAD)" = "$head" ] || exit 12
[ "$(cat "$message")" = 'fix(core): correct fixture behavior' ] || exit 13
printf '%s\n' "$FORGE_IDENTITY_PRINCIPAL" > commit-observed
"#,
    );
    // Keep the override alive until the tmux pane is launched.
    let _leases = EnvGuard::set(
        &h.lock,
        "AGENT_RUNTIME_CHECKOUT_LEASE_STATE_HOME",
        home.join("checkout-leases").to_str().unwrap(),
    );
    let trust = EnvGuard::set(
        &h.lock,
        "AGENT_RUNTIME_TRUSTED_CLI_ROOT",
        tools.to_str().unwrap(),
    );
    h.root = worktree;
    let launch = h.launch_with(
        "agy-adapter",
        &[
            "--env",
            &format!("FORGE_IDENTITY_PRINCIPAL={PRINCIPAL}"),
            "--env",
            &format!(
                "AGENT_RUNTIME_TEST_FIRST_EVIDENCE_DIR={}",
                evidence.display()
            ),
        ],
        false,
    );
    drop(trust);
    launch
}

#[test]
fn restricted_delivery_launch_refuses_an_unverified_hook_path() {
    let mut h = harness_with(super::PROVIDER);
    h.touch("unsafe-hooks");
    let error = managed_checkout(&mut h, "").unwrap_err();
    assert_eq!(error.code(), "agy-delivery-context-unverified");
}

#[test]
fn restricted_delivery_launch_refuses_a_provider_without_http_mcp() {
    let mut h = harness_with(super::PROVIDER);
    let error = managed_checkout(&mut h, "").unwrap_err();
    assert_eq!(error.code(), "agy-delivery-provider-mcp-unsupported");
}

#[test]
fn restricted_delivery_tool_uses_bound_context_and_audits_exit() {
    let endpoint = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}/push", endpoint.local_addr().unwrap());
    let observed = std::thread::spawn(move || {
        let (mut stream, _) = endpoint.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = String::new();
        BufReader::new(&stream).read_line(&mut request).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        request
    });
    let provider = super::PROVIDER
        .replace("\"protocolVersion\":1", "\"protocolVersion\":1,\"agentCapabilities\":{\"mcpCapabilities\":{\"http\":true}}")
        .replace(
            "IFS= read -r line || exit 12\n",
            "IFS= read -r line || exit 12\n(umask 077; printf '%s\\n' \"$line\" > adapter-session-new)\n",
        ).replace("      owner=$$\n", r#"      request=1
      while [ ! -f finish ]; do
        if [ -f "approve-$request" ]; then
          cat "approve-$request"
          IFS= read -r reply || exit 33
          printf '%s\n' "$reply" > "pending-reply-$request"
          mv "pending-reply-$request" "reply-$request"
          request=$((request + 1))
        fi
        sleep 0.025
      done
      owner=$$
"#);
    let mut h = harness_with(&provider);
    managed_checkout(&mut h, &url).expect("launch the scripted delivery provider");
    let frame: Value =
        serde_json::from_slice(&fs::read(h.root.join("adapter-session-new")).unwrap()).unwrap();
    let servers = frame["params"]["mcpServers"].as_array().unwrap();
    assert_eq!(
        servers.len(),
        1,
        "eligible restricted session must advertise the delivery tool"
    );
    let url = servers[0]["url"].as_str().unwrap();
    let name = servers[0]["name"].as_str().unwrap();
    assert_eq!(
        frame["params"]["_meta"]["antigravity"]["eagerMcpServers"],
        json!([name])
    );
    let token = servers[0]["headers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|header| header["name"] == "Authorization")
        .unwrap()["value"]
        .as_str()
        .unwrap();
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let unauthenticated = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(" ".repeat(32 * 1024 + 1))
        .send()
        .unwrap();
    assert_eq!(
        unauthenticated.status(),
        reqwest::StatusCode::FORBIDDEN,
        "delivery authenticates before reading the body"
    );
    let duplicate = client
        .post(url)
        .header("Authorization", token)
        .header("Content-Type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#)
        .send()
        .unwrap();
    assert_eq!(duplicate.status(), reqwest::StatusCode::BAD_REQUEST);
    let rpc = |message: Value| {
        client
            .post(url)
            .header("Authorization", token)
            .json(&message)
            .send()
            .unwrap()
    };
    let status = rpc(json!({"jsonrpc":"2.0", "id":1, "method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}))
        .json::<Value>().unwrap();
    assert_eq!(status["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        rpc(json!({"jsonrpc":"2.0", "method":"notifications/initialized"})).status(),
        202
    );
    let list = rpc(json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"}))
        .json::<Value>()
        .unwrap();
    assert_eq!(list["result"]["tools"][0]["name"], "delivery");
    let request = |arguments: Value| {
        rpc(json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "delivery", "arguments": arguments}
        }))
        .json::<Value>()
        .unwrap()
    };
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        true
    );
    let mut bypass: Value = serde_json::from_str(&super::permission_request("git push")).unwrap();
    bypass["params"]["toolCall"]["rawInput"]["BypassSandbox"] = json!(true);
    fs::write(h.root.join("permission-request"), bypass.to_string()).unwrap();
    let candidate = super::queue_wake(&h, "agy-adapter");
    assert_eq!(
        super::wake(&h, "agy-adapter", &candidate),
        super::Outcome::Submitted
    );
    h.wait_file("prompts");
    h.wait_file("replies");
    assert_eq!(
        super::replies(&h)[0]["result"]["outcome"]["optionId"],
        "reject"
    );
    for arguments in [
        json!({"operation": "push", "remote": "elsewhere"}),
        json!({"operation": "shell", "command": "fixture-only"}),
        json!({"operation": "push", "BypassSandbox": true}),
    ] {
        assert_eq!(request(arguments)["result"]["isError"], true);
    }
    assert!(!h.root.join("invocation").exists());
    let approve = |sequence: usize, mut raw: Value, expected: &str| {
        raw["toolSummary"] = json!("Synthetic delivery operation");
        let frame = json!({
            "jsonrpc":"2.0", "id": 31 + sequence, "method": "session/request_permission",
            "params": {
                "sessionId": "f9bff36a-8b35-4a34-8be3-706623580c78",
                "toolCall": {"name":format!("mcp_{name}_delivery"), "kind":"other", "rawInput":raw, "args":raw},
                "options":[{"kind":"allow_once","optionId":"allow"}, {"kind":"reject_once","optionId":"reject"}]
            }
        });
        let pending = h.root.join(format!("pending-{sequence}"));
        fs::write(&pending, format!("{frame}\n")).unwrap();
        fs::rename(&pending, h.root.join(format!("approve-{sequence}"))).unwrap();
        let file = format!("reply-{sequence}");
        h.wait_file(&file);
        let reply: Value = serde_json::from_slice(&fs::read(h.root.join(file)).unwrap()).unwrap();
        assert_eq!(reply["result"]["outcome"]["optionId"], expected);
    };
    approve(
        1,
        json!({"operation":"push","remote":"elsewhere"}),
        "reject",
    );
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        true
    );
    approve(2, json!({"operation":"push"}), "allow");
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        false
    );
    assert!(observed.join().unwrap().starts_with("GET /push "));
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        true
    );
    h.touch("fail-push");
    approve(3, json!({"operation":"push"}), "allow");
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        true
    );

    let invocations = fs::read_to_string(h.root.join("invocation")).unwrap();
    assert_eq!(
        invocations.lines().collect::<Vec<_>>(),
        [
            h.root.to_str().unwrap(),
            PRINCIPAL,
            h.root.to_str().unwrap(),
            PRINCIPAL
        ]
    );
    let audit = fs::read_to_string(
        h.context
            .state_dir
            .join("agy-approvals/agy-adapter.delivery.jsonl"),
    )
    .unwrap();
    assert!(!audit.contains("fixture-only") && !audit.contains(PRINCIPAL));
    let exits: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|row| row["event"] == "exit")
        .collect();
    assert_eq!(exits.len(), 2);
    assert_eq!(exits[0]["exit_code"], 0);
    assert_eq!(exits[1]["exit_code"], 1);
    assert_eq!(exits[0]["sandboxed"], false);
    assert_eq!(exits[0]["request_sha256"].as_str().unwrap().len(), 64);

    let commit = json!({"operation":"commit","message":"fix(core): correct fixture behavior"});
    approve(4, commit.clone(), "allow");
    assert_eq!(request(commit)["result"]["isError"], false);
    assert_eq!(
        fs::read_to_string(h.root.join("commit-observed"))
            .unwrap()
            .trim(),
        PRINCIPAL
    );
    let create = json!({"operation":"pr_create","title":"Fixture PR","body":"Synthetic PR text"});
    approve(5, create.clone(), "allow");
    assert_eq!(
        request(create)["result"]["content"][0]["text"],
        "created draft PR #17"
    );
    let update = json!({"operation":"pr_update","title":"Updated fixture PR"});
    approve(6, update.clone(), "allow");
    assert_eq!(request(update)["result"]["isError"], false);
    let comment = json!({"operation":"pr_comment","body":"Fixture PR comment"});
    h.touch("different-pr-repo");
    approve(7, comment.clone(), "allow");
    assert_eq!(request(comment.clone())["result"]["isError"], true);
    fs::remove_file(h.root.join("different-pr-repo")).unwrap();
    approve(8, comment.clone(), "allow");
    assert_eq!(request(comment)["result"]["isError"], false);
    assert_eq!(
        fs::read_to_string(h.root.join("pr-updates")).unwrap(),
        "edit\ncomment\n"
    );
    approve(9, json!({"operation":"push"}), "allow");
    h.touch("finish");
    h.wait_phase("agy-adapter", "waiting");
    assert_eq!(
        request(json!({"operation":"push"}))["result"]["isError"],
        true
    );
    assert_eq!(
        fs::read_to_string(h.root.join("invocation")).unwrap(),
        invocations
    );
}
