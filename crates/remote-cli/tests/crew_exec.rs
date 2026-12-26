//! `exec`/`shell --via crew`: a crew-routed route is verified, pinned and run
//! with `ssh -F`. Everything is hermetic: a loopback stub plays the crew
//! service, and fake `ssh` / `ssh-keyscan` executables stand in for OpenSSH.

use std::fs::{self, Permissions};
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use nils_test_support::hermetic::{self, HermeticHome};
use nils_test_support::http::{HttpResponse, LoopbackServer};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "tok-s3cret-value";

// Throwaway public keys generated for these tests, with their `ssh-keygen -l`
// SHA256 fingerprints.
const KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJFukuemVJg5Y2Njfxm4FT16ywoZtPYuEwdpQZ7p56zk";
const FINGERPRINT: &str = "SHA256:N7FaXnvIuL2i1nzCtgsZ6sHV2qxP44QbQKzsGzx+rQ8";
const DECOY_ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBNgOiUMIvh9X4GFvI5LVOZJiUG4n8V8ZTEXDXqEWe9TgLgR0r6HtW9yR5t6iMV3QNekz1nJjiwVkyXh+yUrPjZM=";
const DECOY_ED25519: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPatLeYnthNdXo4uy1IBPFHsFQGOurCIFiftWmnkV5XS";

const CONFIG: &str = "\
Host *
    BatchMode yes
    StrictHostKeyChecking yes
    UpdateHostKeys no
    ForwardAgent no
    ConnectTimeout 6

Host web-1
    HostName 192.0.2.10
    Port 2222
    User deploy
    HostKeyAlias web-1.crew
    HostKeyAlgorithms ssh-ed25519
";

/// What the wrapper adds for an alias without a local entry.
const DEFAULT_IDENTITY: &str = "    IdentityFile \"~/.ssh/id_rsa\"
    IdentityFile \"~/.ssh/id_ed25519\"
    IdentitiesOnly no
";

struct Fixture {
    root: TempDir,
    capture: PathBuf,
    keyscan_capture: PathBuf,
    keyscan_output: PathBuf,
    /// One `ssh -G` output per alias.
    local: PathBuf,
    remote_home: PathBuf,
    home: HermeticHome,
    token_file: PathBuf,
    server: LoopbackServer,
}

fn executable(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
}

fn config_response(body: &str) -> HttpResponse {
    HttpResponse::new(200, body)
        .with_header("Content-Type", "text/plain; charset=utf-8")
        .with_header("X-Crew-Ssh-Revision", "rev-7")
}

/// An RFC 3339 expiry offset from now, so a fixture never depends on a fixed
/// date that will pass.
fn expiry(offset_hours: i64) -> String {
    let ts = jiff::Timestamp::now() + jiff::Span::new().hours(offset_hours);
    ts.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn hosts_response(alias: &str, fingerprint: &str) -> HttpResponse {
    hosts_response_with_key(alias, "ssh-ed25519", fingerprint)
}

fn hosts_response_with_key(alias: &str, key_type: &str, fingerprint: &str) -> HttpResponse {
    HttpResponse::new(
        200,
        format!(
            r#"{{"schema_version":"crew.ssh-hosts.v1","expires_at":"{}","sources":{{"inventory_pin":"pin-1"}},"hosts":[{{"name":"{alias}","from":"agent-a","host_key":{{"type":"{key_type}","fingerprint":"{fingerprint}"}},"purposes":["exec","shell"]}}]}}"#,
            expiry(1)
        ),
    )
}

/// A host list for `web-1` with full control over schema, expiry and
/// purposes.
fn hosts_json(schema: Value, expires_at: Value, purposes: Value) -> HttpResponse {
    HttpResponse::new(
        200,
        json!({
            "schema_version": schema,
            "expires_at": expires_at,
            "sources": {"inventory_pin": "pin-1"},
            "hosts": [{
                "name": "web-1",
                "from": "agent-a",
                "host_key": {"type": "ssh-ed25519", "fingerprint": FINGERPRINT},
                "purposes": purposes
            }]
        })
        .to_string(),
    )
}

/// A current, unexpired `crew.ssh-hosts.v1` list for `web-1` with these
/// purposes.
fn list_with(purposes: Value) -> HttpResponse {
    hosts_json(json!("crew.ssh-hosts.v1"), json!(expiry(1)), purposes)
}

impl Fixture {
    fn new() -> Self {
        Self::with_config(CONFIG)
    }

    fn with_config(config: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        let capture = root.path().join("capture");
        let local = root.path().join("local");
        let remote_home = root.path().join("remote home");
        for dir in [&bin, &capture, &local, &remote_home] {
            fs::create_dir(dir).unwrap();
        }
        executable(&bin, "ssh", include_str!("fixtures/ssh-crew"));
        executable(&bin, "ssh-keyscan", include_str!("fixtures/ssh-keyscan"));
        executable(&bin, "login-shell", include_str!("fixtures/login-shell"));
        let token_file = root.path().join("crew-token");
        fs::write(&token_file, format!("{TOKEN}\n")).unwrap();
        let keyscan_output = root.path().join("keyscan-output");
        fs::write(
            &keyscan_output,
            format!("# scan banner\n192.0.2.10 {KEY}\n"),
        )
        .unwrap();

        let server = LoopbackServer::new().unwrap();
        server.add_route("GET", "/v1/ssh/hosts", hosts_response("web-1", FINGERPRINT));
        server.add_route("GET", "/v1/ssh/config", config_response(config));
        Self {
            keyscan_capture: root.path().join("keyscan-args"),
            keyscan_output,
            capture,
            local,
            remote_home,
            root,
            home: HermeticHome::new(),
            token_file,
            server,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_remote-cli"));
        hermetic::apply(&mut command, &self.home, &[]);
        command
            .env(
                "PATH",
                std::env::join_paths([
                    &self.root.path().join("bin"),
                    Path::new("/usr/bin"),
                    Path::new("/bin"),
                ])
                .unwrap(),
            )
            .env("REMOTE_CLI_CREW_URL", self.server.url())
            .env("REMOTE_CLI_CREW_FROM", "agent-a")
            .env("REMOTE_CLI_CREW_TOKEN_FILE", &self.token_file)
            .env("FAKE_SSH_CAPTURE", &self.capture)
            .env("FAKE_SSH_LOCAL", &self.local)
            .env("FAKE_KEYSCAN_CAPTURE", &self.keyscan_capture)
            .env("FAKE_KEYSCAN_OUTPUT", &self.keyscan_output)
            .env("FIXTURE_REMOTE_HOME", &self.remote_home)
            .env(
                "FIXTURE_REMOTE_SHELL",
                self.root.path().join("bin/login-shell"),
            );
        command
    }

    /// `remote-cli --format json exec web-1 --via crew <extra> -- <argv>`.
    fn exec(&self, extra: &[&str], argv: &[&str]) -> Output {
        self.command()
            .args(["--format", "json", "exec", "web-1", "--via", "crew"])
            .args(extra)
            .arg("--")
            .args(argv)
            .output()
            .unwrap()
    }

    /// What `ssh -G` prints for `alias`.
    fn set_local(&self, alias: &str, settings: impl AsRef<[u8]>) {
        fs::write(self.local.join(alias), settings).unwrap();
    }

    /// ssh got crew's text followed by the wrapper block, with exactly these
    /// identity lines.
    fn assert_composed(&self, crew: &str, identity: &str) {
        assert_eq!(
            self.captured("config"),
            format!(
                "{crew}\nHost *\n    UserKnownHostsFile {dir}/known_hosts\n    GlobalKnownHostsFile /dev/null\n{identity}",
                dir = self.config_dir().display()
            )
        );
    }

    fn set_keyscan(&self, lines: &[&str]) {
        fs::write(&self.keyscan_output, lines.join("\n") + "\n").unwrap();
    }

    fn ssh_started(&self) -> bool {
        self.capture.join("started").exists()
    }

    fn keyscan_started(&self) -> bool {
        self.keyscan_capture.exists()
    }

    fn captured(&self, name: &str) -> String {
        fs::read_to_string(self.capture.join(name)).unwrap()
    }

    fn captured_args(&self, path: &Path) -> Vec<String> {
        nul_split(&fs::read(path).unwrap())
    }

    /// The temp directory remote-cli gave to the fake ssh.
    fn config_dir(&self) -> PathBuf {
        let config = PathBuf::from(self.captured("config-path"));
        config.parent().unwrap().to_path_buf()
    }
}

fn nul_split(bytes: &[u8]) -> Vec<String> {
    bytes
        .strip_suffix(b"\0")
        .unwrap()
        .split(|byte| *byte == 0)
        .map(|part| String::from_utf8(part.to_vec()).unwrap())
        .collect()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn assert_refused(fx: &Fixture, output: &Output, exit: i32, code: &str) {
    assert_refused_with(fx, output, "cli.remote-cli.exec.v1", exit, code)
}

fn assert_refused_with(fx: &Fixture, output: &Output, schema: &str, exit: i32, code: &str) {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    let value = json(output);
    assert_eq!(value["schema_version"], schema);
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], code, "{value}");
    assert!(!fx.ssh_started(), "ssh started despite {code}");
    let all = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    // Failures name the item, never its value.
    for (label, secret) in [
        ("token", TOKEN),
        ("crew url", &fx.server.url()),
        ("token path", fx.token_file.to_str().unwrap()),
        ("config host address", "192.0.2.10"),
        ("config directive", "HostKeyAlias"),
    ] {
        assert!(!all.contains(secret), "{code} output leaked the {label}");
    }
}

/// Every request went to the host list: the config was not fetched.
fn assert_only_hosts_requested(fx: &Fixture) {
    let requests = fx.server.take_requests();
    assert!(
        requests.iter().all(|r| r.path == "/v1/ssh/hosts"),
        "a request followed the host list: {requests:?}"
    );
}

#[test]
fn exec_verifies_the_host_key_and_runs_ssh_with_the_pinned_config() {
    let fx = Fixture::new();
    // A decoy scanned first and the real key after it: only the key whose
    // fingerprint matches crew's is trusted.
    fx.set_keyscan(&[
        "# 192.0.2.10:2222 SSH-2.0-OpenSSH_10.2",
        &format!("[192.0.2.10]:2222 {DECOY_ECDSA}"),
        &format!("[192.0.2.10]:2222 {DECOY_ED25519}"),
        &format!("[192.0.2.10]:2222 {KEY}"),
    ]);
    let output = fx.exec(&["--cwd", "~/"], &["printf", "%s|", "a b", "$HOME"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let value = json(&output);
    assert_eq!(value["schema_version"], "cli.remote-cli.exec.v1");
    assert_eq!(value["ok"], true);
    assert_eq!(value["data"]["stdout"], "a b|$HOME|");
    assert_eq!(value["data"]["host"], "web-1");
    assert_eq!(value["data"]["route_alias"], "web-1");
    assert_eq!(value["data"]["crew_from"], "agent-a");
    assert_eq!(value["data"]["inventory_pin"], "pin-1");
    assert_eq!(value["data"]["config_revision"], "rev-7");
    assert_eq!(value["data"]["connect_timeout_ms"], 6000);

    // The scan targets the effective HostName and Port, and is bounded by the
    // connect timeout crew configured.
    assert_eq!(
        fx.captured_args(&fx.keyscan_capture),
        ["-T", "6", "-p", "2222", "--", "192.0.2.10"]
    );

    // ssh gets exactly `-F <file> -T -- <alias> <command>`, never any `-o`.
    // (stdin is not a terminal here, so it is forwarded and `-n` is absent.)
    let config_path = fx.captured("config-path");
    let args = fx.captured_args(&fx.capture.join("argv"));
    assert_eq!(args.len(), 6, "{args:?}");
    assert_eq!(&args[..5], ["-F", &config_path, "-T", "--", "web-1"]);
    assert!(args[5].starts_with("exec "), "{args:?}");
    assert!(!args.iter().any(|arg| arg.starts_with("-o")), "{args:?}");

    // Crew's config comes first and verbatim; the wrapper only adds the two
    // known-hosts directives and the local identity settings after it.
    let dir = fx.config_dir();
    fx.assert_composed(CONFIG, DEFAULT_IDENTITY);
    // Exactly one trusted key, under the effective HostKeyAlias.
    assert_eq!(fx.captured("known_hosts"), format!("web-1.crew {KEY}\n"));
    assert_eq!(fx.captured("modes"), "drwx------\n-rw-------\n-rw-------\n");

    // Nothing private reaches the result, and the directory is gone.
    assert_eq!(
        value["data"]["stderr"],
        "ssh read <crew-config>/ssh_config\n"
    );
    let all = String::from_utf8_lossy(&output.stdout).into_owned();
    for (label, secret) in [
        ("private directory", dir.to_str().unwrap()),
        ("token", TOKEN),
        ("config directive", "UserKnownHostsFile"),
        ("config host address", "192.0.2.10"),
    ] {
        assert!(!all.contains(secret), "result leaked the {label}");
    }
    assert!(!dir.exists(), "temp dir left behind");
}

#[test]
fn script_and_stdin_file_input_reach_the_remote_command() {
    let fx = Fixture::new();
    let input = fx.root.path().join("input");
    fs::write(&input, b"from a file\n").unwrap();
    let output = fx.exec(&["--stdin-file", input.to_str().unwrap()], &["cat"]);
    assert_eq!(json(&output)["data"]["stdout"], "from a file\n");
    // The caller's own stdin belongs to the remote command, not to `ssh -G`.
    let mut cli = fx
        .command()
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = cli.stdin.take().unwrap();
    stdin.write_all(b"from a pipe\n").unwrap();
    drop(stdin);
    let output = cli.wait_with_output().unwrap();
    assert_eq!(json(&output)["data"]["stdout"], "from a pipe\n");
    assert_eq!(fx.captured("local-stdin"), "");

    let script = fx.root.path().join("script.sh");
    fs::write(&script, "printf '%s\\n' via-script\n").unwrap();
    let output = fx
        .command()
        .args(["--format", "json", "shell", "web-1", "--via", "crew"])
        .args(["--script-file", script.to_str().unwrap()])
        .output()
        .unwrap();
    let value = json(&output);
    assert_eq!(value["schema_version"], "cli.remote-cli.shell.v1");
    assert_eq!(value["data"]["stdout"], "via-script\n");
    assert_eq!(value["data"]["route_alias"], "web-1");
    assert!(!fx.config_dir().exists());
}

#[test]
fn a_host_key_that_cannot_be_verified_never_starts_ssh() {
    let short_timeout = "\
Host *
    BatchMode yes
    StrictHostKeyChecking yes
    UpdateHostKeys no
    ConnectTimeout 1
Host web-1
    HostKeyAlias web-1.crew
";
    let line = |key: &str| format!("192.0.2.10 {key}");
    // (scanner mode, scanner output, config, exit, code)
    let cases: Vec<(&str, Vec<String>, &str, i32, &str)> = vec![
        // The scanned key is not the one crew vouches for.
        (
            "",
            vec![line(DECOY_ED25519), line(DECOY_ECDSA)],
            CONFIG,
            65,
            "crew-host-key-mismatch",
        ),
        // The scanner finds nothing, fails, or never finishes.
        ("", vec![], CONFIG, 69, "crew-host-key-scan-failed"),
        ("fail", vec![], CONFIG, 69, "crew-host-key-scan-failed"),
        (
            "hang",
            vec![],
            short_timeout,
            69,
            "crew-host-key-scan-failed",
        ),
        // Not a key, or a key whose declared type disagrees with its blob:
        // even with the right bytes it is not trusted.
        (
            "",
            vec![line("ssh-ed25519 !!notbase64!!")],
            CONFIG,
            69,
            "crew-host-key-scan-failed",
        ),
        (
            "",
            vec![line(&KEY.replace("ssh-ed25519", "ssh-rsa"))],
            CONFIG,
            69,
            "crew-host-key-scan-failed",
        ),
    ];
    for (mode, lines, config, exit, code) in cases {
        let fx = Fixture::with_config(config);
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        fx.set_keyscan(&lines);
        let started = Instant::now();
        let output = fx
            .command()
            .env("FAKE_KEYSCAN_MODE", mode)
            .args(["--format", "json", "exec", "web-1", "--via", "crew"])
            .args(["--", "true"])
            .output()
            .unwrap();
        assert_refused(&fx, &output, exit, code);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{code}: the scan was not bounded"
        );
    }
}

#[test]
fn a_key_with_crews_fingerprint_but_another_type_never_starts_ssh() {
    let fx = Fixture::new();
    fx.server.add_route(
        "GET",
        "/v1/ssh/hosts",
        hosts_response_with_key("web-1", "ssh-rsa", FINGERPRINT),
    );
    let output = fx.exec(&[], &["true"]);
    assert!(fx.keyscan_started());
    assert_refused(&fx, &output, 65, "crew-host-key-mismatch");
}

#[test]
fn a_matching_key_is_trusted_even_when_the_scanner_exits_non_zero() {
    let fx = Fixture::new();
    // ssh-keyscan fails some key types while another printed a key.
    let output = fx
        .command()
        .env("FAKE_KEYSCAN_EXIT", "1")
        .args([
            "--format", "json", "exec", "web-1", "--via", "crew", "--", "true",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(fx.captured("known_hosts"), format!("web-1.crew {KEY}\n"));
}

#[test]
fn crew_and_config_refusals_stop_before_the_scan_and_before_ssh() {
    let without = |directive: &str| CONFIG.replace(directive, "");
    // (config, exit, code)
    let cases: [(String, i32, &str); 8] = [
        (without("    BatchMode yes\n"), 65, "crew-config-rejected"),
        (
            without("    StrictHostKeyChecking yes\n"),
            65,
            "crew-config-rejected",
        ),
        (
            without("    UpdateHostKeys no\n"),
            65,
            "crew-config-rejected",
        ),
        (
            without("    ConnectTimeout 6\n"),
            65,
            "crew-config-rejected",
        ),
        // A present but unsafe value is as bad as a missing one.
        (
            CONFIG.replace("BatchMode yes", "BatchMode no"),
            65,
            "crew-config-rejected",
        ),
        (
            CONFIG.replace("UpdateHostKeys no", "UpdateHostKeys yes"),
            65,
            "crew-config-rejected",
        ),
        (
            CONFIG.replace("192.0.2.10", "%h.example"),
            65,
            "crew-config-rejected",
        ),
        (
            CONFIG.replace("web-1.crew", "web-1.crew,*"),
            65,
            "crew-config-rejected",
        ),
    ];
    for (config, exit, code) in cases {
        let fx = Fixture::with_config(&config);
        let output = fx.exec(&[], &["true"]);
        assert_refused(&fx, &output, exit, code);
        assert!(!fx.keyscan_started(), "scan ran despite {code}");
    }
}

#[test]
fn crew_service_failures_stop_before_the_scan_and_before_ssh() {
    // Denied by crew.
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/config", HttpResponse::new(400, "no"));
    assert_refused(&fx, &fx.exec(&[], &["true"]), 69, "crew-denied");
    assert!(!fx.keyscan_started());

    // No route for the target.
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/hosts", hosts_response("web-2", FINGERPRINT));
    assert_refused(&fx, &fx.exec(&[], &["true"]), 65, "crew-no-route");
    assert!(!fx.keyscan_started());

    // A fingerprint that is not one: crew-host-key-unsupported.
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/hosts", hosts_response("web-1", KEY));
    assert_refused(
        &fx,
        &fx.exec(&[], &["true"]),
        65,
        "crew-host-key-unsupported",
    );

    // Unreachable crew: a closed port, with no fallback to plain ssh.
    let fx = Fixture::new();
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let output = fx
        .command()
        .env("REMOTE_CLI_CREW_URL", url)
        .args([
            "--format", "json", "exec", "web-1", "--via", "crew", "--", "true",
        ])
        .output()
        .unwrap();
    assert_refused(&fx, &output, 69, "crew-unreachable");

    // Missing operator configuration.
    let fx = Fixture::new();
    let output = fx
        .command()
        .env_remove("REMOTE_CLI_CREW_URL")
        .args([
            "--format", "json", "exec", "web-1", "--via", "crew", "--", "true",
        ])
        .output()
        .unwrap();
    assert_refused(&fx, &output, 64, "crew-env");
}

#[test]
fn a_transfer_only_host_is_refused_by_exec_and_by_shell() {
    // The requested entry lists only `transfer`. A jump host entry with the
    // missing purpose is not consulted: the purpose is checked on the
    // requested host entry.
    let fx = Fixture::new();
    fx.server.add_route(
        "GET",
        "/v1/ssh/hosts",
        HttpResponse::new(
            200,
            json!({
                "schema_version": "crew.ssh-hosts.v1",
                "expires_at": expiry(1),
                "sources": {"inventory_pin": "pin-1"},
                "hosts": [
                    {
                        "name": "web-1",
                        "from": "agent-a",
                        "host_key": {"type": "ssh-ed25519", "fingerprint": FINGERPRINT},
                        "purposes": ["transfer"],
                        "proxy_jump": "jump-1"
                    },
                    {
                        "name": "jump-1",
                        "from": "agent-a",
                        "host_key": {"type": "ssh-ed25519", "fingerprint": FINGERPRINT},
                        "purposes": ["exec", "shell"]
                    }
                ]
            })
            .to_string(),
        ),
    );
    let output = fx.exec(&[], &["true"]);
    assert_refused(&fx, &output, 65, "crew-purpose-not-listed");
    assert!(!fx.keyscan_started(), "scan ran for a transfer-only host");
    assert_only_hosts_requested(&fx);

    // `shell` refuses the same entry: one purpose does not imply the other.
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/hosts", list_with(json!(["transfer"])));
    let script = fx.root.path().join("script.sh");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    let output = fx
        .command()
        .args(["--format", "json", "shell", "web-1", "--via", "crew"])
        .args(["--script-file", script.to_str().unwrap()])
        .output()
        .unwrap();
    assert_refused_with(
        &fx,
        &output,
        "cli.remote-cli.shell.v1",
        65,
        "crew-purpose-not-listed",
    );
    assert!(!fx.keyscan_started(), "scan ran for a transfer-only host");
    assert_only_hosts_requested(&fx);
}

#[test]
fn purposes_do_not_imply_each_other() {
    // An `exec`-only entry refuses `shell` ...
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/hosts", list_with(json!(["exec"])));
    let script = fx.root.path().join("script.sh");
    fs::write(&script, "#!/bin/sh\n").unwrap();
    let output = fx
        .command()
        .args(["--format", "json", "shell", "web-1", "--via", "crew"])
        .args(["--script-file", script.to_str().unwrap()])
        .output()
        .unwrap();
    assert_refused_with(
        &fx,
        &output,
        "cli.remote-cli.shell.v1",
        65,
        "crew-purpose-not-listed",
    );
    assert!(!fx.keyscan_started(), "scan ran for an exec-only host");
    assert_only_hosts_requested(&fx);

    // ... and a `shell`-only entry refuses `exec`.
    let fx = Fixture::new();
    fx.server
        .add_route("GET", "/v1/ssh/hosts", list_with(json!(["shell"])));
    let output = fx.exec(&[], &["true"]);
    assert_refused(&fx, &output, 65, "crew-purpose-not-listed");
    assert!(!fx.keyscan_started(), "scan ran for a shell-only host");
    assert_only_hosts_requested(&fx);
}

#[test]
fn an_expired_host_list_is_refused_before_the_config_is_fetched() {
    let fx = Fixture::new();
    fx.server.add_route(
        "GET",
        "/v1/ssh/hosts",
        hosts_json(
            json!("crew.ssh-hosts.v1"),
            json!(expiry(-1)),
            json!(["exec", "shell"]),
        ),
    );
    let output = fx.exec(&[], &["true"]);
    assert_refused(&fx, &output, 65, "crew-list-expired");
    assert!(!fx.keyscan_started(), "scan ran for an expired list");
    assert_only_hosts_requested(&fx);
}

#[test]
fn a_foreign_schema_host_list_is_refused_before_the_config_is_fetched() {
    for schema in [json!("crew.ssh-hosts.v2"), json!(7)] {
        let fx = Fixture::new();
        fx.server.add_route(
            "GET",
            "/v1/ssh/hosts",
            hosts_json(schema, json!(expiry(1)), json!(["exec", "shell"])),
        );
        let output = fx.exec(&[], &["true"]);
        assert_refused(&fx, &output, 65, "crew-schema-unsupported");
        assert!(!fx.keyscan_started(), "scan ran for a foreign schema");
        assert_only_hosts_requested(&fx);
    }
}

#[test]
fn known_hosts_and_scan_use_the_effective_settings_not_the_alias_block_alone() {
    // First value wins in file order, so `Host *` decides Port and
    // HostKeyAlias even though the alias block sets its own. HostName falls
    // back to the alias.
    let config = "\
Host *
    BatchMode yes
    StrictHostKeyChecking yes
    UpdateHostKeys no
    ConnectTimeout 9
    Port 2200
    HostKeyAlias shared.crew

Host web-1
    Port 2222
    HostKeyAlias web-1.crew
";
    let fx = Fixture::with_config(config);
    let output = fx.exec(&[], &["true"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fx.captured_args(&fx.keyscan_capture),
        ["-T", "9", "-p", "2200", "--", "web-1"]
    );
    assert_eq!(fx.captured("known_hosts"), format!("shared.crew {KEY}\n"));
    assert_eq!(json(&output)["data"]["connect_timeout_ms"], 9000);
}

#[test]
fn connect_timeout_belongs_to_crew_config_on_the_crew_path() {
    let fx = Fixture::new();
    let output = fx
        .command()
        .args(["exec", "web-1", "--via", "crew", "--connect-timeout", "3"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(64), "{output:?}");
    assert!(!fx.keyscan_started() && !fx.ssh_started());
}

/// Poll until `path` holds a PID written by the fake ssh.
fn wait_for_pid(path: &Path) -> i32 {
    let limit = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid) = fs::read_to_string(path)
            .ok()
            .and_then(|pid| pid.strip_suffix('\n')?.parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < limit, "fake ssh did not signal readiness");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn private_files_are_removed_after_a_deadline() {
    let fx = Fixture::new();
    let pid_file = fx.root.path().join("ssh.pid");
    let output = fx
        .command()
        .env("FAKE_SSH_MODE", "hold")
        .env("FAKE_SSH_PID_FILE", &pid_file)
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--timeout", "1", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124), "{output:?}");
    let value = json(&output);
    assert_eq!(value["error"]["code"], "deadline-exceeded");
    // The fake transport holds the termination request too, which is bounded.
    assert_eq!(value["data"]["remote_termination"], "unconfirmed");
    assert!(!fx.config_dir().exists(), "temp dir left behind");
}

#[test]
fn a_deadline_terminates_the_remote_command_over_the_verified_crew_route() {
    let fx = Fixture::new();
    // The fake ssh accepts nothing but the private `-F` config.
    let output = fx.exec(&["--timeout", "1"], &["sleep", "20"]);
    assert_eq!(output.status.code(), Some(124), "{output:?}");
    let value = json(&output);
    assert_eq!(value["data"]["remote_termination"], "confirmed", "{value}");
    assert!(!fx.config_dir().exists(), "temp dir left behind");
}

#[test]
fn private_files_are_removed_after_a_handled_signal() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let fx = Fixture::new();
        let pid_file = fx.root.path().join("ssh.pid");
        let cli = fx
            .command()
            .env("FAKE_SSH_MODE", "hold")
            .env("FAKE_SSH_PID_FILE", &pid_file)
            .args(["--format", "json", "exec", "web-1", "--via", "crew"])
            .args(["--timeout", "0", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let ssh_pid = wait_for_pid(&pid_file);
        let dir = fx.config_dir();
        assert!(dir.exists());
        // SAFETY: The signal target is the CLI child spawned by this test.
        unsafe { libc::kill(cli.id() as i32, signal) };
        let output = cli.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(128 + signal), "{output:?}");
        assert_eq!(json(&output)["error"]["code"], "interrupted");
        assert!(!dir.exists(), "temp dir left behind after signal {signal}");
        // SAFETY: Probe the fake ssh PID it published itself.
        assert_ne!(unsafe { libc::kill(ssh_pid, 0) }, 0, "ssh still running");
    }
}

#[test]
fn a_route_alias_with_a_user_part_is_refused_before_matching_or_scanning() {
    // OpenSSH splits `user@` off before matching Host blocks, so such an
    // alias could land on a block that skips the validated settings.
    let config = CONFIG.replace("Host web-1", "Host ops@web-1");
    let fx = Fixture::with_config(&config);
    fx.server.add_route(
        "GET",
        "/v1/ssh/hosts",
        hosts_response("ops@web-1", FINGERPRINT),
    );
    let output = fx
        .command()
        .args(["--format", "json", "exec", "ops@web-1", "--via", "crew"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_refused(&fx, &output, 65, "crew-invalid");
    assert!(!fx.keyscan_started(), "scan ran for a non-plain alias");
}

#[test]
fn crew_variables_never_reach_ssh_or_the_scanner() {
    let fx = Fixture::new();
    // Every variable with the prefix is the operator's, not only the three
    // the wrapper reads.
    let output = fx
        .command()
        .env("REMOTE_CLI_CREW_TOKEN", "extra-synthetic-token")
        .env("REMOTE_CLI_CREW_BACKUP_URL", "https://backup.invalid")
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(fx.captured("crew-env"), "");
    assert_eq!(fx.captured("local-env"), "");
    let scanner_env = fs::read_to_string(format!("{}.env", fx.keyscan_capture.display())).unwrap();
    assert_eq!(scanner_env, "");

    // A diagnostic that expands the environment cannot expose the service.
    let output = fx
        .command()
        .env("FAKE_SSH_MODE", "identity")
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(255), "{output:?}");
    let all = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(all.contains("Identity file"), "diagnostic was not reported");
    assert!(
        !all.contains(&fx.server.url()),
        "result leaked the crew url"
    );
}

#[test]
fn environment_expansion_in_crew_values_is_refused() {
    for value in ["${HOME}", "$HOME", "${REMOTE_CLI_CREW_URL}"] {
        let config = CONFIG.replace("User deploy", &format!("User {value}"));
        let fx = Fixture::with_config(&config);
        assert_refused(&fx, &fx.exec(&[], &["true"]), 65, "crew-config-rejected");
        assert!(!fx.keyscan_started(), "scan ran for {value}");
    }
}

#[test]
fn unsupported_whitespace_cannot_hide_a_host_pattern() {
    // OpenSSH separates words only at spaces and tabs, so a no-break space
    // makes `web-1<nbsp>other` one pattern that never matches the alias.
    for separator in ['\u{a0}', '\u{2003}', '\u{3000}', '\u{85}'] {
        let config = CONFIG.replace("Host web-1", &format!("Host web-1{separator}other"));
        let fx = Fixture::with_config(&config);
        assert_refused(&fx, &fx.exec(&[], &["true"]), 65, "crew-config-rejected");
        assert!(
            !fx.keyscan_started(),
            "scan ran for U+{:04X}",
            separator as u32
        );
    }
}

#[test]
fn a_missing_host_key_alias_is_refused_even_when_everything_else_is_valid() {
    let config = CONFIG.replace("    HostKeyAlias web-1.crew\n", "");
    let fx = Fixture::with_config(&config);
    assert_refused(&fx, &fx.exec(&[], &["true"]), 65, "crew-config-rejected");
    assert!(!fx.keyscan_started());
}

#[test]
fn each_alias_gets_only_its_own_local_identity_settings() {
    const KEYS: [(&str, &str); 2] = [
        ("web-1", "~/keys/first"),
        ("web-2", "/keys/with space/second"),
    ];
    let block = CONFIG.split_once("Host web-1").unwrap().1;
    let config = format!(
        "{CONFIG}\nHost web-2{}",
        block.replace("web-1.crew", "web-2.crew")
    );
    for (alias, key) in KEYS {
        let fx = Fixture::with_config(&config);
        fx.server
            .add_route("GET", "/v1/ssh/hosts", hosts_response(alias, FINGERPRINT));
        // Everything but the two identity settings is the client's own and
        // must not reach the crew route.
        for (name, key) in KEYS {
            fx.set_local(
                name,
                format!(
                    "host {name}\nuser local-user\nhostname local.invalid\nport 2022\n\
                     identitiesonly yes\nproxycommand local-proxy %h\nidentityfile {key}\n\
                     identityfile none\nidentityagent /local/agent.sock\n\
                     certificatefile /local/cert.pub\nuserknownhostsfile /local/known\n\
                     globalknownhostsfile /local/global-known\nstricthostkeychecking false\n"
                ),
            );
        }
        let output = fx
            .command()
            .args(["--format", "json", "exec", alias, "--via", "crew"])
            .args(["--", "true"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        fx.assert_composed(
            &config,
            &format!(
                "    IdentityFile \"{key}\"\n    IdentityFile \"none\"\n    IdentitiesOnly yes\n"
            ),
        );
        assert_eq!(
            fx.captured_args(&fx.capture.join("local-argv")),
            ["-T", "-G", "--", alias]
        );
        assert_eq!(
            fx.captured_args(&fx.keyscan_capture),
            ["-T", "6", "-p", "2222", "--", "192.0.2.10"]
        );
    }
}

/// The identity refusal names the alias and no path, and comes before the
/// scan and the ssh login.
fn assert_identity_refused(fx: &Fixture, output: &Output, context: &str) {
    assert_refused(fx, output, 69, "crew-local-identity");
    assert!(!fx.keyscan_started(), "scan ran for {context}");
    let message = json(output)["error"]["message"].to_string();
    assert!(message.contains("web-1"), "{message}");
    assert!(!message.contains("keys"), "{context} leaked: {message}");
}

#[test]
fn a_local_identity_value_that_cannot_be_copied_literally_is_refused() {
    let with_key = |key: &[u8]| {
        let good = b"identitiesonly yes\nidentityfile ~/keys/good\nidentityfile ";
        [good, key, b"\n"].concat()
    };
    for local in [
        with_key(b"%d/keys/id"),
        with_key(b"/keys/$USER"),
        with_key(b"/keys/a\"b"),
        with_key(b"/keys/a\\b"),
        with_key(b"/keys/a\tb"),
        with_key(b"/keys/a\rb"),
        with_key(b"/keys/\xff"),
        with_key(b""),
        // Either setting is missing, or the switch is not a plain yes or no.
        b"identitiesonly yes\n".to_vec(),
        b"identityfile /keys/id\n".to_vec(),
        b"identitiesonly maybe\nidentityfile /keys/id\n".to_vec(),
    ] {
        let context = String::from_utf8_lossy(&local).into_owned();
        let fx = Fixture::new();
        fx.set_local("web-1", local);
        assert_identity_refused(&fx, &fx.exec(&[], &["true"]), &context);
    }
}

fn assert_unreadable_local_configuration_is_refused(mode: &str) {
    let fx = Fixture::new();
    fx.set_local("web-1", "identitiesonly yes\nidentityfile /keys/id\n");
    let started = Instant::now();
    let output = fx
        .command()
        .env("FAKE_SSH_LOCAL_MODE", mode)
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_identity_refused(&fx, &output, mode);
    assert!(started.elapsed() < Duration::from_secs(15), "not bounded");
}

#[test]
fn a_failing_ssh_g_is_refused_even_when_it_printed_settings() {
    assert_unreadable_local_configuration_is_refused("fail");
}

#[test]
fn an_ssh_g_that_does_not_finish_is_refused() {
    assert_unreadable_local_configuration_is_refused("hang");
}

#[test]
fn a_missing_ssh_is_refused_before_the_scan() {
    let fx = Fixture::new();
    // PATH has only the fixtures, so the real ssh cannot run instead.
    let bin = fx.root.path().join("bin");
    fs::remove_file(bin.join("ssh")).unwrap();
    let output = fx
        .command()
        .env("PATH", &bin)
        .args(["--format", "json", "exec", "web-1", "--via", "crew"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_identity_refused(&fx, &output, "a missing ssh");
}

#[test]
fn a_crew_config_that_sets_an_identity_directive_is_refused() {
    for directive in ["IdentityFile /crew/id", "IdentitiesOnly yes"] {
        let config = CONFIG.replace("User deploy", &format!("User deploy\n    {directive}"));
        let fx = Fixture::with_config(&config);
        assert_refused(&fx, &fx.exec(&[], &["true"]), 65, "crew-config-rejected");
        assert!(!fx.keyscan_started(), "scan ran for {directive}");
    }
}

#[test]
fn identity_paths_in_ssh_diagnostics_are_redacted() {
    let fx = Fixture::new();
    // One path is a prefix of another, and `~/` is also printed expanded.
    fx.set_local(
        "web-1",
        "identitiesonly yes\nidentityfile /keys/id\nidentityfile /keys/id_two\n\
         identityfile ~/keys/three\nidentityfile none\n",
    );
    for format in ["json", "text"] {
        let output = fx
            .command()
            .env("FAKE_SSH_MODE", "missing-keys")
            .args(["--format", format, "exec", "web-1", "--via", "crew"])
            .args(["--", "true"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(255), "{output:?}");
        let stderr = if format == "json" {
            json(&output)["data"]["stderr"].as_str().unwrap().to_owned()
        } else {
            String::from_utf8(output.stderr).unwrap()
        };
        let redacted = "configured: <identity-file>\n\
                        no such identity: <identity-file>: No such file or directory\n";
        let expected = format!("{}configured: none\n", redacted.repeat(3));
        assert!(stderr.contains(&expected), "{stderr}");
        assert!(!stderr.contains("keys"), "{stderr}");
    }
}

#[test]
fn crew_resolve_does_not_read_the_local_ssh_configuration() {
    let fx = Fixture::new();
    let output = fx
        .command()
        .args(["--format", "json", "crew", "resolve", "web-1"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!fx.capture.join("local-argv").exists() && !fx.ssh_started());
}
