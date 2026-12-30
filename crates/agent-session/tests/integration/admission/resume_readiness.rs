//! Exercise the same explicit relaunch through the CLI and authenticated HTTP.
use super::*;
use pretty_assertions::assert_eq;

fn explicit_resume(agent: &str, http: bool, exits: bool) {
    let f = Fixture::new(None);
    let root = f.dir.path();
    let (_socket_dir, socket) = nils_test_support::short_socket_path("resume.sock");
    super::super::cli::write_executable(
        &f.tmux,
        &format!(
            "#!/bin/sh\nunset TMUX\nexec {} -f /dev/null -S {} \"$@\"\n",
            shell_words::quote(&crate::real_tmux_path().to_string_lossy()),
            shell_words::quote(&socket.to_string_lossy())
        ),
    );
    super::super::cli::write_executable(
        &f.provider,
        if exits {
            "#!/bin/sh\nexit 17\n"
        } else {
            "#!/bin/sh\ncase \"$1\" in --help|--version) exit 0;; esac\nexec sleep 30\n"
        },
    );
    let args = if agent == "claude" {
        vec!["--resume", "resume-session-id"]
    } else {
        vec![
            "resume",
            "resume-session-id",
            "--cd",
            root.to_str().unwrap(),
            "--no-alt-screen",
        ]
    };
    write_resumable_session_record_with_agent_bin(
        &root.join("state"),
        "recover",
        agent,
        "hs-recover",
        root,
        &args,
        Some(&f.provider),
    );
    // The live pane belongs to this daemon until the test closes it.
    let server = http.then(|| f.serve());
    let result = if let Some((_, url)) = &server {
        let response = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("{url}/recover/resume"))
            .bearer_auth("fixture-token")
            .send()
            .unwrap();
        let status = response.status();
        let result = response.json::<Value>().unwrap();
        assert_eq!(status, 500, "{result}");
        result
    } else {
        let output = f
            .command()
            .args(["resume", "recover", "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        envelope(&output)
    };
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"]["code"], "resume-not-ready", "{result}");
    let details = &result["error"]["details"];
    let list = envelope(
        &f.command()
            .args(["list", "--format", "json"])
            .output()
            .unwrap(),
    );
    let session = &list["data"][0];
    if exits {
        assert_eq!(details["outcome"], "relaunch-exited");
        assert_eq!(details["cause"], "provider-exited");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("exited")
        );
        assert_eq!(session["status"], "stopped");
    } else {
        assert_eq!(details["outcome"], "not-ready");
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("within 5 seconds")
        );
        assert_eq!(session["status"], "running");
        let again = f
            .command()
            .args(["resume", "recover", "--format", "json"])
            .output()
            .unwrap();
        assert!(again.status.success());
        assert_eq!(
            envelope(&again)["data"]["session_incarnation"],
            session["session_incarnation"]
        );
        assert!(
            Command::new(&f.tmux)
                .args(["kill-session", "-t", "=hs-recover"])
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn explicit_resume_reports_provider_exit() {
    for agent in ["claude", "codex"] {
        for http in [false, true] {
            explicit_resume(agent, http, true);
        }
    }
}

#[test]
fn explicit_resume_timeout_leaves_claude_running() {
    explicit_resume("claude", true, false);
}

#[test]
fn explicit_resume_timeout_leaves_codex_running() {
    explicit_resume("codex", false, false);
}
