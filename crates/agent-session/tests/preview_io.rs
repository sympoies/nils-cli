#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const TARGET: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-000000000000";
const FILES: usize = 3_000;
const TMUX: &str = r#"#!/bin/sh
case "$1" in
  display-message) printf '$88\t%%88\t77\n' ;;
  show-environment)
    case "$4" in
      AGENT_SESSION_ID) printf 'AGENT_SESSION_ID=target\n' ;;
      AGENT_SESSION_STATE_DIR) printf 'AGENT_SESSION_STATE_DIR=%s\n' "$AGENT_SESSION_STATE_DIR" ;;
      AGENT_SESSION_RUNTIME_ID) printf 'AGENT_SESSION_RUNTIME_ID=launch-target\n' ;;
    esac ;;
  has-session) exit 0 ;;
  *) exit 42 ;;
esac
"#;

fn compile_counter(root: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/preview_io_count.c");
    let library = root.join("count-transcripts.so");
    let mut command = Command::new("cc");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default());
    if cfg!(target_os = "macos") {
        command.arg("-dynamiclib");
    } else {
        command.args(["-shared", "-fPIC"]);
    }
    command.arg("-o").arg(&library).arg(&source);
    if cfg!(target_os = "linux") {
        command.arg("-ldl");
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    library
}

fn transcript(provider: &str, id: &str, text: &str, turns: usize) -> String {
    let (header, event, row) = if provider == "codex" {
        (
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{"id":id,
                "cwd":"/work/example","source":"cli","timestamp":"2026-01-01T00:00:00Z"}})
            ),
            format!(
                "{}\n",
                json!({"type":"event_msg","payload":{"type":"user_message","message":text}})
            ),
            json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":text}]}}),
        )
    } else {
        (
            String::new(),
            String::new(),
            json!({"type":"user","sessionId":id,"cwd":"/work/example","promptSource":"typed",
                "message":{"role":"user","content":text}}),
        )
    };
    header + &format!("{event}{row}\n").repeat(turns)
}

fn record(provider: &str, session: &str, id: &str) -> Value {
    json!({"schema_version":"agent-session.session.v1","id":session,"agent":provider,
        "mode":"interactive","cwd":"/work/example","tmux_session":"hs-preview",
        "created_at":"2000-01-01T00:00:00Z","updated_at":"2000-01-01T00:00:00Z",
        "runtime":{"kind":"tmux","tmux_session":"hs-preview","generation":1,
            "started_at":"2000-01-01T00:00:00Z","launch_id":format!("launch-{session}")},
        "provider_resume":{"provider":provider,"session_id":id,"captured_at":"2026-01-01T00:00:00Z",
            "capture_method":"synthetic","resume_args":["resume",id]}})
}

fn preview(root: &Path, counter: &Path) -> (Value, [u64; 3]) {
    let loader = if cfg!(target_os = "macos") {
        "DYLD_INSERT_LIBRARIES"
    } else {
        "LD_PRELOAD"
    };
    let result = Command::new(env!("CARGO_BIN_EXE_agent-session"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("CODEX_HOME", root.join("codex"))
        .env("CLAUDE_CONFIG_DIR", root.join("claude"))
        .env("AGENT_SESSION_STATE_DIR", root.join("state"))
        .env("AGENT_SESSION_TMUX_BIN", root.join("tmux-fixture"))
        .env("AGENT_SESSION_CODEX_SCAN_SLICE_MS", "5000")
        .env("AGENT_SESSION_CLAUDE_RESUME_SCAN_SLICE_MS", "5000")
        .env(
            "AGENT_SESSION_HISTORY_CATALOG_SCAN_MAX_DURATION_MS",
            "120000",
        )
        .env("AGENT_SESSION_FIXTURE_HISTORY_ROOT", root)
        .env(loader, counter)
        .args([
            "previews", "target", "--rows", "5", "--parts", "v1", "--format", "json",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{stderr}");
    let metrics: Vec<u64> = stderr
        .lines()
        .find_map(|line| line.strip_prefix("fixture-transcript-io "))
        .expect("transcript counter output")
        .split_whitespace()
        .map(|value| value.parse().unwrap())
        .collect();
    let mut data = serde_json::from_slice::<Value>(&result.stdout).unwrap()["data"].clone();
    data.as_object_mut()
        .unwrap()
        .remove("last_prompt_continuity");
    (data, metrics.try_into().unwrap())
}

fn assert_current(data: &Value, prompt: &str) {
    assert_eq!(data["last_prompt_state"], "current");
    assert_eq!(data["last_prompt"]["text"], prompt);
    assert_eq!(data["start"].as_array().unwrap().len(), 5);
    assert_eq!(data["latest"].as_array().unwrap().len(), 5);
}

fn assert_full_scan(metrics: [u64; 3], provider: &str, stage: &str) {
    assert!(
        metrics[0] >= FILES as u64 && metrics[2] > 8_000_000,
        "{provider} {stage} should run full discovery, got {metrics:?}",
    );
}

#[test]
fn preview_history_io_stays_bounded_during_unrelated_activity() {
    let temp = tempfile::tempdir().unwrap();
    let temp_root = temp.path().canonicalize().unwrap();
    let counter = compile_counter(&temp_root);
    let mut over_budget = Vec::new();
    for provider in ["codex", "claude"] {
        let root = temp_root.join(provider);
        let codex = root.join("codex/sessions");
        let claude = root.join("claude/projects");
        fs::create_dir_all(&codex).unwrap();
        let histories = if provider == "codex" {
            fs::create_dir_all(&claude).unwrap();
            codex
        } else {
            let physical = root.join("claude-transcripts");
            fs::create_dir_all(&physical).unwrap();
            fs::create_dir_all(claude.parent().unwrap()).unwrap();
            symlink(&physical, claude).unwrap();
            physical.join("project")
        };
        fs::create_dir_all(&histories).unwrap();
        let target = histories.join(format!("{TARGET}.jsonl"));
        let prefix = transcript(provider, TARGET, "first prompt", 8);
        let original = format!(
            "{prefix}{}",
            transcript(provider, TARGET, "target prompt", 512)
        );
        fs::write(&target, &original).unwrap();
        let unrelated = "unrelated content ".repeat(30);
        for index in 0..FILES {
            let id = format!("22222222-2222-4222-8222-{index:012}");
            let mut contents = transcript(provider, &id, &unrelated, 16);
            if provider == "codex" && matches!(index, 1 | 2) {
                let (header, rows) = contents.split_once('\n').unwrap();
                let mut metadata: Value = serde_json::from_str(header).unwrap();
                metadata["payload"]["source"] = if index == 1 {
                    json!("exec")
                } else {
                    json!({"subagent": {}})
                };
                contents = format!("{metadata}\n{rows}");
            }
            fs::write(histories.join(format!("{id}.jsonl")), contents).unwrap();
        }
        let target_record = root.join("state/sessions/target");
        let other_record = root.join("state/sessions/other");
        for dir in [root.join("state"), root.join("state/sessions")] {
            fs::create_dir(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for (dir, session, id) in [
            (&target_record, "target", TARGET),
            (&other_record, "other", OTHER),
        ] {
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(
                dir.join("session.json"),
                serde_json::to_vec(&record(provider, session, id)).unwrap(),
            )
            .unwrap();
        }
        let tmux = root.join("tmux-fixture");
        fs::write(&tmux, TMUX).unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();

        let (expected, cold) = preview(&root, &counter);
        assert_current(&expected, "target prompt");
        assert_full_scan(cold, provider, "cold");
        eprintln!("{provider} cold transcript I/O {cold:?}");
        for stage in ["unchanged", "unrelated activity"] {
            if stage == "unrelated activity" {
                let other = histories.join(format!("{OTHER}.jsonl"));
                let mut file = OpenOptions::new().append(true).open(other).unwrap();
                let full = transcript(provider, OTHER, "later prompt", 1);
                let row = full.lines().last().unwrap();
                writeln!(file, "{row}").unwrap();
                let new_id = "33333333-3333-4333-8333-333333333333";
                fs::write(
                    histories.join(format!("{new_id}.jsonl")),
                    transcript(provider, new_id, "new unrelated transcript", 8),
                )
                .unwrap();
                let mut updated = record(provider, "other", OTHER);
                updated["title"] = json!("other session rename");
                fs::write(
                    other_record.join("session.json"),
                    serde_json::to_vec(&updated).unwrap(),
                )
                .unwrap();
            }
            let (actual, warm) = preview(&root, &counter);
            assert_eq!(actual, expected, "{provider} {stage}");
            check_budget(&mut over_budget, provider, stage, cold, warm);
            eprintln!("{provider} {stage} transcript I/O {warm:?}");
        }
        if provider == "codex" {
            for index in [1, 2] {
                let id = format!("22222222-2222-4222-8222-{index:012}");
                let mut file = OpenOptions::new()
                    .append(true)
                    .open(histories.join(format!("{id}.jsonl")))
                    .unwrap();
                writeln!(
                    file,
                    "{}",
                    transcript(provider, &id, "later prompt", 1)
                        .lines()
                        .last()
                        .unwrap()
                )
                .unwrap();
            }
            let (data, warm) = preview(&root, &counter);
            assert_eq!(data, expected);
            check_budget(
                &mut over_budget,
                provider,
                "exec and subagent appends",
                cold,
                warm,
            );
            eprintln!("{provider} exec and subagent appends transcript I/O {warm:?}");
            // An object source the readers do not know is not proven
            // unrelated to this session: one new rollout must still force
            // complete discovery instead of a cache hit.
            let unknown_id = "44444444-4444-4444-8444-000000000003";
            let unknown = histories.join(format!("{unknown_id}.jsonl"));
            let contents = transcript(provider, unknown_id, "unknown source", 8);
            let (header, rows) = contents.split_once('\n').unwrap();
            let mut metadata: Value = serde_json::from_str(header).unwrap();
            metadata["payload"]["source"] = json!({"future-object-source": {}});
            fs::write(&unknown, format!("{metadata}\n{rows}")).unwrap();
            let (fallback_data, fallback) = preview(&root, &counter);
            assert_eq!(fallback_data, expected);
            assert_full_scan(fallback, provider, "unknown object source");
            eprintln!("{provider} unknown object source transcript I/O {fallback:?}");
        }

        let new_folder = if provider == "codex" {
            histories.join("000")
        } else {
            histories.parent().unwrap().join("000")
        };
        fs::create_dir(&new_folder).unwrap();
        let second = new_folder.join(format!("{TARGET}.jsonl"));
        let parked = target.with_extension("old");
        let foreign = target.with_extension("replacement");
        for stage in [
            "replacement",
            "truncation",
            "rotation",
            "new file",
            "foreign replacement",
        ] {
            preview(&root, &counter);
            let (before, warm) = preview(&root, &counter);
            assert_eq!(before, expected, "{provider} {stage} before mutation");
            check_budget(&mut over_budget, provider, stage, cold, warm);
            match stage {
                "replacement" => {
                    fs::write(
                        &foreign,
                        transcript(provider, TARGET, "replacement prompt", 8),
                    )
                    .unwrap();
                    fs::rename(&foreign, &target).unwrap();
                }
                "foreign replacement" => {
                    fs::write(&foreign, transcript(provider, OTHER, "foreign content", 8)).unwrap();
                    fs::rename(&foreign, &target).unwrap();
                }
                "truncation" => OpenOptions::new()
                    .write(true)
                    .open(&target)
                    .unwrap()
                    .set_len(prefix.len() as u64)
                    .unwrap(),
                "rotation" => {
                    fs::rename(&target, &parked).unwrap();
                    fs::write(&target, transcript(provider, TARGET, "rotated prompt", 8)).unwrap();
                }
                "new file" => {
                    fs::write(&second, transcript(provider, TARGET, "new segment", 8)).unwrap();
                }
                _ => unreachable!(),
            }
            let (after, fallback) = preview(&root, &counter);
            assert_full_scan(fallback, provider, stage);
            match stage {
                "replacement" => assert_current(&after, "replacement prompt"),
                "foreign replacement" => {
                    assert_eq!(after["last_prompt_state"], "unavailable");
                    assert_eq!(after["history_error"], "history-not-found");
                    assert_eq!(after["latest"], json!([]));
                }
                "truncation" => assert_current(&after, "first prompt"),
                "rotation" => assert_current(&after, "rotated prompt"),
                "new file" => {
                    assert_eq!(after["last_prompt_state"], "unavailable");
                    let latest = after["latest"].as_array().unwrap().last().unwrap();
                    if provider == "codex" {
                        assert_eq!(latest["text"], "new segment");
                    } else {
                        // The catalog's managed Claude candidates use project enumeration order.
                        assert!(matches!(
                            latest["text"].as_str(),
                            Some("new segment" | "target prompt")
                        ));
                    }
                }
                _ => unreachable!(),
            }
            match stage {
                "rotation" => {
                    fs::rename(&parked, &target).unwrap();
                }
                "new file" => fs::remove_file(&second).unwrap(),
                _ => fs::write(&target, &original).unwrap(),
            }
        }

        if provider == "codex" {
            preview(&root, &counter);
            let (_, warm) = preview(&root, &counter);
            check_budget(
                &mut over_budget,
                provider,
                "before changed header",
                cold,
                warm,
            );
            // A same-size rewrite can change only the header's session ID.
            let other = histories.join(format!("{OTHER}.jsonl"));
            let contents = fs::read_to_string(&other).unwrap();
            let changed = contents.replacen(OTHER, TARGET, 1);
            assert_eq!(contents.len(), changed.len());
            fs::write(&other, changed).unwrap();
            let (data, fallback) = preview(&root, &counter);
            assert_eq!(data["last_prompt_state"], "unavailable");
            assert_full_scan(fallback, provider, "changed header now matches target");
        } else {
            preview(&root, &counter);
            let (_, warm) = preview(&root, &counter);
            check_budget(
                &mut over_budget,
                provider,
                "before candidate symlink",
                cold,
                warm,
            );
            symlink(&target, &second).unwrap();
            let (data, fallback) = preview(&root, &counter);
            assert_eq!(data["last_prompt_state"], "unavailable");
            assert_eq!(data["latest"], expected["latest"]);
            assert_full_scan(fallback, provider, "new candidate symlink");
            fs::remove_file(&second).unwrap();

            let account = root.join("linked-account");
            fs::create_dir(&account).unwrap();
            let account_link = account.join("projects");
            symlink(histories.parent().unwrap(), &account_link).unwrap();
            let mut updated = record(provider, "target", TARGET);
            updated["claude_account_binding"] = json!({
                "schema_version": "agent-session.claude-account-binding.v1",
                "selected_account": "fixture-account",
                "revision": 1,
                "state": "bound",
                "applied_runtime_id": "launch-target",
                "config_dir": account,
                "updated_at": "2026-01-01T00:00:00Z",
            });
            fs::write(
                target_record.join("session.json"),
                serde_json::to_vec(&updated).unwrap(),
            )
            .unwrap();
            preview(&root, &counter);
            for stage in ["linked account", "linked account with unrelated append"] {
                if stage == "linked account with unrelated append" {
                    let mut file = OpenOptions::new()
                        .append(true)
                        .open(histories.join(format!("{OTHER}.jsonl")))
                        .unwrap();
                    write!(
                        file,
                        "{}",
                        transcript(provider, OTHER, "still unrelated", 1)
                    )
                    .unwrap();
                }
                let (data, warm) = preview(&root, &counter);
                assert_eq!(data, expected);
                check_budget(&mut over_budget, provider, stage, cold, warm);
                eprintln!("{provider} {stage} transcript I/O {warm:?}");
            }

            // Retarget the account link without changing the managed binding.
            let outside = root.join("outside-projects");
            let account_project = outside.join("project");
            fs::create_dir_all(&account_project).unwrap();
            fs::write(
                account_project.join(format!("{TARGET}.jsonl")),
                transcript(provider, TARGET, "account prompt", 8),
            )
            .unwrap();
            fs::remove_file(&account_link).unwrap();
            symlink(&outside, &account_link).unwrap();
            for _ in 0..2 {
                let (data, metrics) = preview(&root, &counter);
                assert_current(&data, "account prompt");
                assert_eq!(data["latest"], expected["latest"]);
                assert_full_scan(metrics, provider, "outside configured History roots");
            }
        }
    }
    assert_eq!(over_budget, Vec::<String>::new());
}

fn check_budget(
    over_budget: &mut Vec<String>,
    provider: &str,
    stage: &str,
    cold: [u64; 3],
    warm: [u64; 3],
) {
    if warm
        .iter()
        .zip(cold)
        .any(|(&current, baseline)| current > baseline / 10)
    {
        over_budget.push(format!(
            "{provider} {stage}: transcript opens, reads, and bytes {warm:?} exceed 10x reduction from {cold:?}",
        ));
    }
}
