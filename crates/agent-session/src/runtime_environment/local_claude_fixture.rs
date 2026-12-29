//! Run the actual held command from a fake tmux with disposable gates and broker.
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

pub(crate) const ORIGINAL: &str = "{\"model\":\"ordinary\"}\n";

pub(crate) fn args() -> Vec<String> {
    let settings = json!({
        "env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:9/custom"},
        "hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"fixture-mail"}]}]}
    });
    [
        "--model",
        "local",
        "--effort",
        "high",
        // Restart must replay both options without reading the shadowed file.
        "--settings=unused.json",
        "--settings",
        &settings.to_string(),
    ]
    .map(String::from)
    .to_vec()
}

pub(crate) fn require_trusted_start(root: &Path) {
    let cwd = root.canonicalize().unwrap();
    let source = json!({
        "oauthAccount": {"accountUuid":"synthetic-secret"},
        "primaryApiKey":"synthetic-secret",
        "projects":{
            (cwd.to_str().unwrap()):{"hasTrustDialogAccepted":true,"token":"synthetic-secret"},
            "/unrelated":{"hasTrustDialogAccepted":true}
        }
    });
    fs::write(root.join(".claude.json"), source.to_string()).unwrap();
    fs::write(root.join("require-trust"), "").unwrap();
}

pub(crate) fn install(lock: &GlobalStateLock, root: &Path, tmux: &Path) -> Vec<EnvGuard> {
    let home = root.join(".claude");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("settings.json"), ORIGINAL).unwrap();
    let provider = root.join("claude");
    fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
case "$1" in
  --version) echo '9.9.9 (Fixture)'; exit ;;
  --session-id|--resume) ;;
  *) exit 1 ;;
esac
dir=${CLAUDE_CONFIG_DIR:-$HOME/.claude}
case "$dir" in "$HOME"/*) ;; *) exit 2 ;; esac
if [ -f "$HOME/require-trust" ]; then
  python3 - "$dir/.claude.json" <<'PYTHON' || exit 3
import json, os, sys
with open(sys.argv[1]) as state:
    assert json.load(state) == {
        "hasCompletedOnboarding": True,
        "hasSeenAutoDefaultNotice": True,
        "projects": {os.path.realpath(os.environ["HOME"]): {"hasTrustDialogAccepted": True}},
    }
PYTHON
fi
printf '%s\n' "$dir" > "$HOME/destination"
printf '%s\n' "$@" > "$HOME/argv"
if [ -f "$dir/settings.json" ]; then cat "$dir/settings.json" > "$HOME/previous"; fi
printf '%s\n' '{"model":"local","effortPerModel":{"local":"high"}}' > "$dir/settings.json"
"#,
    )
    .unwrap();
    fs::set_permissions(&provider, fs::Permissions::from_mode(0o755)).unwrap();
    let original = fs::read_to_string(tmux).unwrap();
    let pane = r#"
if [ "$1" = capture-pane ]; then
  printf '────────────────────\n❯\302\240\n────────────────────\n  status\n'
  exit 0
fi
if [ "$1" = new-session ]; then
  (
    set -eu
    export CLAUDE_CONFIG_DIR="$HOME/stale"
    while [ "$1" != -- ]; do
      case "$1" in CLAUDE_CONFIG_DIR=*|AGENT_SESSION_PRIVATE_PROVIDER_ENV=*) export "$1";; esac
      shift
    done
    [ "$5" = agent-session-held-launch ]
    script=$4
    # Replace the seven broker arguments after the held script and argv[0].
    shift 12
    : > "$HOME/gate"
    export AGENT_SESSION_STATE_DIR="$HOME/disposable" AGENT_SESSION_ID=fixture
    sh -c "$script" fixture "$HOME/gate" "$HOME/gate" "$HOME/beat" "$HOME/cap" fixture 1 /usr/bin/true "$@"
  ) || exit 1
fi
"#;
    fs::write(tmux, original.replacen('\n', pane, 1)).unwrap();
    let mut guards: Vec<_> = super::provider_facts::CLAUDE_KEYS
        .iter()
        .map(|key| EnvGuard::remove(lock, key))
        .collect();
    guards.extend([
        EnvGuard::set(lock, "HOME", root.to_str().unwrap()),
        EnvGuard::set(lock, "XDG_CONFIG_HOME", root.to_str().unwrap()),
        EnvGuard::remove(lock, "AGENT_SESSION_CLAUDE_ACCOUNT_BROKER"),
        EnvGuard::remove(lock, "CLAUDE_CONFIG_DIR"),
        EnvGuard::remove(lock, "AGENT_SESSION_ID"),
        EnvGuard::set(lock, "AGENT_SESSION_CLAUDE_BIN", provider.to_str().unwrap()),
    ]);
    guards
}

pub(crate) fn check(root: &Path, record: &crate::SessionRecord) -> PathBuf {
    let dir = PathBuf::from(fs::read_to_string(root.join("destination")).unwrap().trim());
    let saved = fs::read_to_string(dir.join("settings.json")).unwrap();
    assert_eq!(
        saved.trim(),
        r#"{"model":"local","effortPerModel":{"local":"high"}}"#
    );
    assert_eq!(
        fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
        ORIGINAL
    );
    assert_eq!(
        crate::session_effective_provider_config_dir(record).as_ref(),
        Some(&dir)
    );
    assert_eq!(
        crate::provider_prompt::history_root_for_record(record),
        Some(dir.join("projects"))
    );
    assert_eq!(
        fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(dir.join("settings.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(!dir.join(".credentials.json").exists());
    let argv = fs::read_to_string(root.join("argv")).unwrap();
    let mut expected = args();
    let raw = expected.last_mut().unwrap();
    let mut settings: serde_json::Value = serde_json::from_str(raw).unwrap();
    settings["crossSessionInbound"] = json!("refuse");
    *raw = settings.to_string();
    assert!(
        argv.ends_with(&format!("{}\n", expected.join("\n"))),
        "{argv}"
    );
    dir
}

pub(crate) fn start(
    context: &crate::CliContext,
    root: &Path,
    tmux: &Path,
    id: &str,
) -> Result<crate::StartView, crate::CliError> {
    use clap::Parser;
    let cli = crate::cli::Cli::try_parse_from([
        "agent-session",
        "start",
        "--agent",
        "claude",
        "--id",
        id,
        "--cwd",
        root.to_str().unwrap(),
        "--tmux-bin",
        tmux.to_str().unwrap(),
    ])
    .unwrap();
    let crate::cli::Command::Start(mut args) = cli.command else {
        unreachable!()
    };
    args.agent_args = self::args();
    crate::start_session(context, *args, crate::StartFailureDisposition::ReturnError)
}
