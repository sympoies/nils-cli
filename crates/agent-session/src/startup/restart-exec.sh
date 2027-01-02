# A successful exec replaces this shell and drops its EXIT trap, including
# when the new program immediately returns 127. Bash needs execfail to run
# the trap on an exec error in a non-interactive shell.
if [ -n "$BASH_VERSION" ]; then shopt -s execfail; fi
startup_dir="$AGENT_SESSION_STATE_DIR/sessions/$AGENT_SESSION_ID"
launch_failed() {
  code=startup-exited
  command -v "$1" >/dev/null 2>&1 || code=agent-binary-unavailable
  printf 'runtime\n' > "$startup_dir/.startup-stage"
  printf '%s\n' "$code" > "$startup_dir/.startup-failure"
}
trap 'launch_failed "$1"' EXIT
printf 'provider_client\n' > "$startup_dir/.startup-stage"
exec "$@"
