//! How many tmux clients one identity check starts, and what it answers.
use super::*;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

/// Answers `show-environment` like tmux 3.6: commands separated by `;` run in
/// order until one fails, and a variable that is not set exits 1. Each client
/// appends one line with its locale to `clients`.
const TMUX: &str = r#"#!/bin/sh
root=$(dirname "$0")
printf 'client LC_ALL=%s\n' "$LC_ALL" >> "$root/clients"
[ -e "$root/stall" ] && sleep 20
if [ -e "$root/slow-once" ]; then
  rm "$root/slow-once"
  sleep 0.6
fi
if [ -e "$root/fail-once" ]; then
  rm "$root/fail-once"
  exit 1
fi
[ "$1" = show-environment ] || exit 42
while [ "$#" -ge 4 ] && [ "$1" = show-environment ] && [ "$2" = -t ]; do
  if ! grep -E "^-?$4(=|\$)" "$root/env"; then
    printf 'unknown variable: %s\n' "$4" >&2
    exit 1
  fi
  shift 4
  [ "$#" -eq 0 ] && exit "$(cat "$root/status" 2>/dev/null || echo 0)"
  [ "$1" = ';' ] || exit 42
  shift
done
exit 42
"#;

struct Fixture {
    root: tempfile::TempDir,
    context: CliContext,
    record: SessionRecord,
    tmux: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let tmux = root.path().join("tmux");
        fs::write(&tmux, TMUX).unwrap();
        nils_test_support::make_executable_and_warm(&tmux);
        let context = CliContext {
            state_dir: root.path().join("state"),
            host: None,
        };
        let record = json!({
            "schema_version": "agent-session.session.v1", "id": "fixture", "agent": "claude",
            "mode": "interactive", "title": null, "cwd": "/", "tmux_session": "hs-fixture",
            "prompt_file": null, "log_file": null, "created_at": "2000-01-01T00:00:00Z",
            "updated_at": "2000-01-01T00:00:00Z",
            "runtime": {"kind": "tmux", "tmux_session": "hs-fixture", "generation": 1,
                "started_at": "2000-01-01T00:00:00Z", "launch_id": "launch-fixture"},
        });
        let dir = context.state_dir.join("sessions/fixture");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session.json"), record.to_string()).unwrap();
        let fixture = Self {
            record: serde_json::from_value(record).unwrap(),
            root,
            context,
            tmux,
        };
        fixture.set_environment(&fixture.expected());
        fixture
    }

    fn expected(&self) -> [String; 3] {
        [
            "AGENT_SESSION_ID=fixture".to_string(),
            format!(
                "AGENT_SESSION_STATE_DIR={}",
                crate::display_path(&self.context.state_dir)
            ),
            "AGENT_SESSION_RUNTIME_ID=launch-fixture".to_string(),
        ]
    }

    fn set_environment(&self, lines: &[String]) {
        fs::write(self.root.path().join("env"), lines.join("\n") + "\n").unwrap();
    }

    /// Run `check` and return its error code with the clients it started.
    fn run(
        &self,
        budget: Duration,
        check: impl Fn(&Admission<'_>) -> Result<(), CliError>,
    ) -> (Option<String>, Vec<String>) {
        let log = self.root.path().join("clients");
        let _ = fs::remove_file(&log);
        let args = GuardArgs {
            require_empty_composer: true,
            ..GuardArgs::default()
        };
        let result = check(&Admission {
            stopped_idle: &Default::default(),
            context: &self.context,
            record: &self.record,
            args: &args,
            tmux_bin: &self.tmux,
            verify_composer: true,
            deadline: Instant::now() + budget,
        });
        let clients = fs::read_to_string(&log).unwrap_or_default();
        (
            result.err().map(|error| error.code().to_string()),
            clients.lines().map(str::to_string).collect(),
        )
    }

    fn identity(&self, stage: &str) -> (Option<String>, usize) {
        let (code, clients) = self.run(Duration::from_secs(60), |admission| {
            admission.identity(stage)
        });
        (code, clients.len())
    }
}

const MISMATCH: &str = "send-identity-mismatch";
const UNOBSERVABLE: &str = "send-identity-unobservable";

#[test]
fn every_stage_reads_the_identity_with_one_tmux_client() {
    let fixture = Fixture::new();
    for stage in ["admission", "claimed", "submit", "confirmation", "cleanup"] {
        assert_eq!(fixture.identity(stage), (None, 1), "{stage}");
    }
}

#[test]
fn a_wrong_identity_value_is_a_mismatch_with_one_tmux_client() {
    let fixture = Fixture::new();
    for index in 0..3 {
        let mut lines = fixture.expected();
        lines[index].push_str("-other");
        fixture.set_environment(&lines);
        assert_eq!(
            fixture.identity("admission"),
            (Some(MISMATCH.to_string()), 1),
            "{}",
            lines[index]
        );
    }
}

/// The first unusable value in reading order names the refusal, so a wrong
/// value before a missing one stays a mismatch.
#[test]
fn a_missing_identity_value_refuses_with_the_code_of_the_first_problem() {
    let fixture = Fixture::new();
    let [id, state_dir, runtime] = fixture.expected();
    let wrong = |line: &String| format!("{line}-other");
    let removed = "-AGENT_SESSION_STATE_DIR".to_string();
    for (lines, code) in [
        (vec![state_dir.clone(), runtime.clone()], UNOBSERVABLE),
        (vec![id.clone(), runtime.clone()], UNOBSERVABLE),
        (vec![id.clone(), state_dir.clone()], UNOBSERVABLE),
        (vec![id.clone(), removed, runtime.clone()], UNOBSERVABLE),
        (vec![], UNOBSERVABLE),
        (vec![wrong(&id), state_dir.clone()], MISMATCH),
        (vec![id.clone(), wrong(&state_dir)], MISMATCH),
        (vec![wrong(&state_dir), runtime.clone()], UNOBSERVABLE),
    ] {
        fixture.set_environment(&lines);
        assert_eq!(
            fixture.identity("admission"),
            (Some(code.to_string()), 1),
            "{lines:?}"
        );
    }
}

/// A failed read refuses, also when the next one would succeed.
#[test]
fn a_failed_read_refuses_without_a_second_client() {
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("fail-once"), "").unwrap();
    assert_eq!(
        fixture.identity("admission"),
        (Some(UNOBSERVABLE.to_string()), 1)
    );
    assert_eq!(fixture.identity("admission"), (None, 1));
}

/// Three right values prove nothing when the client did not succeed or
/// printed more than the three values.
#[test]
fn right_values_from_an_unclean_answer_are_refused() {
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("status"), "1").unwrap();
    assert_eq!(
        fixture.identity("admission").0.as_deref(),
        Some(UNOBSERVABLE)
    );
    fs::remove_file(fixture.root.path().join("status")).unwrap();
    let mut lines = fixture.expected().to_vec();
    lines.push("AGENT_SESSION_RUNTIME_ID=launch-other".to_string());
    fixture.set_environment(&lines);
    assert_eq!(
        fixture.identity("admission").0.as_deref(),
        Some(UNOBSERVABLE)
    );
}

/// The long value would be a mismatch if its size did not refuse it first.
#[test]
fn an_answer_above_the_size_cap_is_refused() {
    let fixture = Fixture::new();
    for (padding, code) in [(1024, MISMATCH), (20 * 1024, UNOBSERVABLE)] {
        let mut lines = fixture.expected();
        lines[2].push_str(&"x".repeat(padding));
        fixture.set_environment(&lines);
        for stage in ["admission", "cleanup"] {
            assert_eq!(
                fixture.identity(stage),
                (Some(code.to_string()), 1),
                "{stage}, {padding} bytes more"
            );
        }
    }
}

/// With a replacement character the value would be a mismatch.
#[test]
fn an_answer_that_is_not_utf8_is_refused() {
    let fixture = Fixture::new();
    let mut environment = fixture.expected().join("\n").into_bytes();
    environment.extend_from_slice(b"\xff\n");
    fs::write(fixture.root.path().join("env"), environment).unwrap();
    assert_eq!(
        fixture.identity("admission"),
        (Some(UNOBSERVABLE.to_string()), 1)
    );
}

#[test]
fn a_stalled_tmux_refuses_after_one_client_and_within_the_budget() {
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("stall"), "").unwrap();
    // The per-command limit ends the read before the budget does.
    assert_eq!(
        fixture.identity("admission"),
        (Some(UNOBSERVABLE.to_string()), 1)
    );
    // The read uses up the whole budget.
    let (code, clients) = fixture.run(Duration::from_millis(300), |admission| {
        admission.identity("admission")
    });
    assert_eq!(code.as_deref(), Some("send-guard-observation-timeout"));
    assert_eq!(clients.len(), 1);
}

/// tmux replaces characters that the client's locale cannot show. Every read
/// uses the same locale, so the way of reading never changes the answer.
#[test]
fn every_identity_read_before_cleanup_uses_the_c_locale() {
    let fixture = Fixture::new();
    fixture.set_environment(&fixture.expected()[..2]);
    let (_, clients) = fixture.run(Duration::from_secs(60), |admission| {
        admission.identity("admission")
    });
    assert!(!clients.is_empty());
    assert!(
        clients.iter().all(|client| client == "client LC_ALL=C"),
        "{clients:?}"
    );
}

/// The gate prices a proof from the time of three clients divided by three.
#[test]
fn the_proof_cost_gate_still_measures_three_tmux_clients() {
    let fixture = Fixture::new();
    let (code, clients) = fixture.run(Duration::from_secs(600), |admission| {
        admission.require_affordable_proof("two\nrows of text to paste")
    });
    assert_eq!(code, None);
    assert_eq!(clients.len(), 3);
}

#[test]
fn one_slow_identity_read_does_not_refuse_an_affordable_wrapped_paste() {
    let fixture = Fixture::new();
    // One 600 ms read prices 90 trips at 18 s even if the other two are instant.
    fs::write(fixture.root.path().join("slow-once"), "").unwrap();
    let (code, clients) = fixture.run(Duration::from_secs(15), |admission| {
        admission.require_affordable_proof("two\nrows of text to paste")
    });
    assert_eq!(code, None);
    assert_eq!(clients.len(), 6);
}

#[test]
fn a_short_budget_cannot_be_spent_on_a_second_proof_sample() {
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("slow-once"), "").unwrap();
    let (code, clients) = fixture.run(Duration::from_secs(3), |admission| {
        admission.require_affordable_proof("two\nrows of text to paste")
    });
    assert_eq!(code.as_deref(), Some("send-guard-observation-timeout"));
    assert_eq!(clients.len(), 3);
}
