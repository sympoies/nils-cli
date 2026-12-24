// Shared synthetic tmux state; each harness owns its send invocation.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use nils_test_support::cmd::CmdOutput;
use serde_json::{Value, json};

struct Fixture {
    temp: nils_test_support::tempdir::ScopedTempDir,
}

impl Fixture {
    fn new(provider: &str) -> Self {
        let (temp, _) = nils_test_support::short_socket_path("socket");
        let dir = temp.path().join("state/sessions/guarded");
        fs::create_dir_all(&dir).unwrap();
        let record = json!({
            "schema_version": "agent-session.session.v1", "id": "guarded",
            "agent": provider, "mode": "interactive", "title": null,
            "cwd": temp.path(), "tmux_session": "modeled-guarded",
            "prompt_file": null, "log_file": null,
            "created_at": "2000-01-01T00:00:00Z", "updated_at": "2000-01-01T00:00:00Z",
            "runtime": { "kind": "tmux", "tmux_session": "modeled-guarded",
                "generation": 1, "launch_id": "runtime-one", "started_at": "2000-01-01T00:00:00Z" },
            "delete_tmux_identity": { "launch_id": "runtime-one", "session_id": "$42",
                "pane_id": "%42", "pane_pid": 42 },
            "provider_resume": { "provider": provider, "session_id": "provider-one",
                "captured_at": "2000-01-01T00:00:00Z", "capture_method": "fixture", "resume_args": [] }
        });
        fs::write(
            dir.join("session.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        fs::write(temp.path().join("provider"), provider).unwrap();
        fs::write(temp.path().join("composer"), "").unwrap();
        fs::write(temp.path().join("calls"), "").unwrap();
        tmux_model::install(&temp.path().join("tmux"));
        let fixture = Self { temp };
        fixture.idle();
        fixture
    }

    fn root(&self) -> &Path {
        self.temp.path()
    }

    /// Put a shell script in front of the modeled tmux, which stays available
    /// beside it as `tmux-model`.
    fn wrap_tmux(&self, script: &str) {
        let tmux = self.root().join("tmux");
        // Replace the link; writing through it would reach the test executable.
        fs::rename(&tmux, self.root().join("tmux-model")).unwrap();
        fs::write(&tmux, script).unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn idle(&self) {
        let document = json!({
            "schema_version": "agent-session.activity.v1", "runtime_id": "runtime-one",
            "runtime_generation": 1, "seen_event_count": 0,
            "state": { "schema_version": "agent-session.turn-state.v1", "phase": "waiting",
                "phase_changed_at": "2000-01-01T00:00:00Z", "revision": 2,
                "source": { "kind": "provider_hook", "confidence": "authoritative" } }
        });
        fs::write(
            self.root().join("state/sessions/guarded/activity.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
    }

    fn send(&self, extra: &[&str]) -> CmdOutput {
        self.send_text(Some("continue-fixture"), extra)
    }

    fn send_text(&self, text: Option<&str>, extra: &[&str]) -> CmdOutput {
        let state = self.root().join("state");
        let tmux = self.root().join("tmux");
        let mut args = vec![
            "--state-dir",
            state.to_str().unwrap(),
            "send",
            "guarded",
            "--tmux-bin",
            tmux.to_str().unwrap(),
            "--format",
            "json",
            "--key",
            "enter",
        ];
        if let Some(text) = text {
            args.extend_from_slice(&["--text", text]);
        }
        args.extend_from_slice(extra);
        run_fixture(self.root(), &args)
    }

    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.root().join("calls"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn no_delivery(&self) {
        assert!(
            self.calls()
                .iter()
                .all(|call| !matches!(call[0].as_str(), "paste-buffer" | "send-keys"))
        );
        assert!(!self.root().join("submissions").exists());
    }

    fn refused(&self, output: &CmdOutput, code: &str) -> Value {
        assert_eq!(output.code, 1, "{}", output.stderr_text());
        let value = output.stdout_json();
        assert_eq!(value["error"]["code"], code, "{value}");
        value
    }
}
