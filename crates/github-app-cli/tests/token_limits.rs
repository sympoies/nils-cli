//! Exercise the binary with a throwaway key and a single loopback exchange.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::{fs, thread};

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const TOKEN: &str = "synthetic-token";
const LIMITS: &[&str] = &["--repository", "widget", "--permission", "actions=read"];

fn synthetic_key() -> &'static str {
    static PEM: OnceLock<String> = OnceLock::new();
    PEM.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("app-token-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("fixture");
        let status = Command::new("ssh-keygen")
            .env_clear()
            .env("HOME", &dir)
            .args(["-q", "-t", "rsa", "-b", "2048", "-m", "PEM", "-N", "", "-f"])
            .arg(&path)
            .status()
            .unwrap();
        let key = fs::read_to_string(path);
        fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
        key.unwrap()
    })
}

fn exchange(args: &[&str], status: &str, response: Value) -> (Output, Option<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = response.to_string();
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            return None;
        }
        assert_eq!(
            line.trim(),
            "POST /app/installations/2/access_tokens HTTP/1.1"
        );
        let mut length = 0;
        for header in reader.by_ref().lines() {
            let header = header.unwrap();
            if header.is_empty() {
                break;
            }
            if let Some(size) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = size.trim().parse().unwrap();
            }
        }
        let mut request = vec![0; length];
        reader.read_exact(&mut request).unwrap();
        stream.write_all(reply.as_bytes()).unwrap();
        Some(request)
    });
    let output = Command::new(env!("CARGO_BIN_EXE_github-app-cli"))
        .env_clear()
        .env("GITHUB_APP_PRIVATE_KEY", synthetic_key())
        .args([
            "token",
            "--app-id",
            "1",
            "--installation-id",
            "2",
            "--api-url",
        ])
        .arg(format!("http://{addr}"))
        .args(args)
        .output()
        .unwrap();
    // Release accept when validation stopped the command before connecting.
    drop(TcpStream::connect(addr));
    (output, server.join().unwrap())
}

fn response() -> Value {
    json!({
        "token": TOKEN, "expires_at": "2030-01-01T00:00:00Z",
        "repositories": [{"name":"widget"}],
        "permissions": {"actions":"read", "metadata":"read"},
        "message": "private-response-marker"
    })
}

#[test]
fn requested_limits_are_sent_and_metadata_read_is_allowed() {
    let (out, request) = exchange(LIMITS, "201 Created", response());
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&request.unwrap()).unwrap(),
        json!({"repositories":["widget"],"permissions":{"actions":"read"}})
    );
    assert_eq!(out.stdout, format!("{TOKEN}\n").as_bytes());
    assert!(out.stderr.is_empty());
}

#[test]
fn repeated_limits_match_independent_of_response_order_and_repository_case() {
    let mut reply = response();
    reply["repositories"] = json!([{"full_name":"example/Docs"}, {"name":"widget"}]);
    reply["permissions"]["issues"] = json!("write");
    let mut args = LIMITS.to_vec();
    args.extend([
        "--repository",
        "docs",
        "--permission",
        "issues=write",
        "--format",
        "json",
    ]);
    let (out, request) = exchange(&args, "201 Created", reply);
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&request.unwrap()).unwrap(),
        json!({"repositories":["widget","docs"],"permissions":{"actions":"read","issues":"write"}})
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains(TOKEN));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["ok"],
        true
    );
}

#[test]
fn each_limit_can_be_used_alone() {
    for (args, expected) in [
        (&LIMITS[..2], json!({"repositories":["widget"]})),
        (&LIMITS[2..], json!({"permissions":{"actions":"read"}})),
    ] {
        let mut reply = response();
        reply
            .as_object_mut()
            .unwrap()
            .remove(if args[0] == "--repository" {
                "permissions"
            } else {
                "repositories"
            });
        let (out, request) = exchange(args, "201 Created", reply);
        assert!(out.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&request.unwrap()).unwrap(),
            expected
        );
    }
}

#[test]
fn no_limits_keep_the_empty_post_and_output_contract() {
    let reply = json!({"token":TOKEN,"expires_at":"2030-01-01T00:00:00Z"});
    for format in ["text", "json"] {
        let (out, request) = exchange(&["--format", format], "201 Created", reply.clone());
        assert!(out.status.success());
        assert_eq!(request, Some(vec![]));
        assert!(out.stderr.is_empty());
        if format == "text" {
            assert_eq!(out.stdout, format!("{TOKEN}\n").as_bytes());
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap(),
                json!({
                    "schema_version":"cli.github-app-cli.token.v1", "ok":true,
                    "data":{"token_type":"installation","expires_at":reply["expires_at"],"permissions":null}
                })
            );
        }
    }
}

fn rejected(reply: Value, status: &str, limit: &str) {
    for format in ["text", "json"] {
        let mut args = LIMITS.to_vec();
        args.extend(["--format", format]);
        let (out, request) = exchange(&args, status, reply.clone());
        assert!(request.is_some());
        assert_eq!(out.status.code(), Some(69));
        for stream in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(stream);
            assert!(!text.contains(TOKEN));
            assert!(!text.contains("private-response-marker"));
        }
        if format == "text" {
            assert!(out.stdout.is_empty());
            assert!(String::from_utf8_lossy(&out.stderr).contains(limit));
        } else {
            let error: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(error["ok"], false);
            assert!(error["error"]["message"].as_str().unwrap().contains(limit));
        }
    }
}

#[test]
fn extra_repository_withholds_token() {
    let mut reply = response();
    reply["repositories"] = json!([{"name":"widget"},{"name":"other"}]);
    rejected(reply, "201 Created", "repository");
}

#[test]
fn extra_permission_withholds_token() {
    let mut reply = response();
    reply["permissions"]["issues"] = json!("read");
    rejected(reply, "201 Created", "permission");
}

#[test]
fn higher_permission_withholds_token() {
    for name in ["actions", "metadata"] {
        let mut reply = response();
        reply["permissions"][name] = json!("write");
        rejected(reply, "201 Created", "permission");
    }
}

#[test]
fn missing_or_contradictory_grants_withhold_token() {
    for (key, limit) in [
        ("repositories", "repository"),
        ("permissions", "permission"),
    ] {
        let mut reply = response();
        reply.as_object_mut().unwrap().remove(key);
        rejected(reply, "201 Created", limit);
    }
    let mut reply = response();
    reply["repositories"] = json!([{"name":"widget","full_name":"example/other"}]);
    rejected(reply, "201 Created", "repository");
    let mut reply = response();
    reply["repository_selection"] = json!("all");
    rejected(reply, "201 Created", "repository");
    let mut reply = response();
    reply["repositories"] = json!([{"name":"other"}]);
    rejected(reply, "201 Created", "repository");
    let mut reply = response();
    reply["permissions"] = json!({"metadata":"read"});
    rejected(reply, "201 Created", "permission");
}

#[test]
fn scoped_api_errors_do_not_echo_the_provider_message() {
    let mut reply = response();
    reply["message"] = json!(format!("{TOKEN} private-response-marker"));
    rejected(reply, "422 Unprocessable Entity", "HTTP 422");
}

#[test]
fn invalid_limits_stop_before_the_request() {
    for args in [
        vec!["--repository", ""],
        vec!["--repository", "org/repo"],
        vec!["--repository", "bad name"],
        vec!["--repository", "widget", "--repository", "Widget"],
        vec!["--permission", ""],
        vec!["--permission", "actions"],
        vec!["--permission", "=read"],
        vec!["--permission", "actions="],
        vec!["--permission", "actions=read=write"],
        vec!["--permission", "bad name=read"],
        vec!["--permission", "actions=execute"],
        vec!["--permission", "actions=admin"],
        vec![
            "--permission",
            "actions=read",
            "--permission",
            "actions=write",
        ],
    ] {
        let (out, request) = exchange(&args, "201 Created", response());
        assert!(request.is_none(), "{args:?}");
        assert_eq!(out.status.code(), Some(64));
        assert!(String::from_utf8_lossy(&out.stderr).contains(args[0]));
    }
}

#[test]
fn token_help_describes_repeatable_limits() {
    let out = Command::new(env!("CARGO_BIN_EXE_github-app-cli"))
        .env_clear()
        .args(["token", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.contains("--repository <NAME>"));
    assert!(help.contains("--permission <NAME=LEVEL>"));
}
