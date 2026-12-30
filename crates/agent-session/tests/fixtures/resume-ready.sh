# A held relaunch replaces the stopped pane. Keep the observations scoped to
# this invocation so the next fixture command can model another stopped pane.
resume_env="$0.resume-env"
resume_live=false
if [ "$1" = new-session ]; then
  (
    while [ "$#" -gt 0 ] && [ "$1" != agent-session-held-launch ]; do shift; done
    [ "$#" -ge 7 ] && [ "$7" -gt 1 ]
  ) && {
    printf '%s\n' "$PPID" > "$resume_env"
    for arg in "$@"; do
      case "$arg" in
        AGENT_SESSION_ID=*|AGENT_SESSION_STATE_DIR=*|AGENT_SESSION_RUNTIME_ID=*)
          printf '%s\n' "$arg" >> "$resume_env" ;;
      esac
    done
  }
elif [ -f "$resume_env" ] && [ "$(head -1 "$resume_env")" = "$PPID" ]; then
  resume_live=true
  case "$1" in
    capture-pane)
      printf '› \033[2mAsk Codex to do anything\033[0m\n\n  100%% left\n'
      exit 0 ;;
    show-environment)
      # Model the Claude SessionStart activity for this launch only.
      python3 - "$resume_env" <<'PY'
import json, pathlib, sys
env = dict(row.split("=", 1) for row in pathlib.Path(sys.argv[1]).read_text().splitlines()[1:])
directory = pathlib.Path(env["AGENT_SESSION_STATE_DIR"]) / "sessions" / env["AGENT_SESSION_ID"]
if json.loads((directory / "session.json").read_text())["agent"] == "claude":
    path = directory / "activity.json"
    activity = json.loads(path.read_text())
    if activity["runtime_id"] == env["AGENT_SESSION_RUNTIME_ID"] and activity["state"]["phase"] == "starting":
        activity["state"].update(phase="waiting", source=dict(kind="provider_hook", provider="claude", confidence="authoritative"))
        path.write_text(json.dumps(activity))
PY
      while [ "$#" -ge 4 ]; do
        grep "^$4=" "$resume_env" || exit 1
        shift 4
        [ "$#" -eq 0 ] || shift
      done
      exit 0 ;;
  esac
fi
