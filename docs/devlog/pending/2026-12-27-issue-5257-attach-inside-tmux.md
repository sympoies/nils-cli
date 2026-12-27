## 2026-12-27 - the local attach command works in a shell inside tmux
<!-- devlog-id: 2026-12-27-issue-5257-attach-inside-tmux -->

### Result

- agent-session returns `env -u TMUX tmux attach -t <session>` as the local
  attach command, so the string still attaches when it is pasted into a shell
  that already runs inside tmux. The SSH form's remote part carries the same
  prefix because one helper builds both, and read-only Antigravity sessions
  keep `-r`.

### Why / context

- Issue #5257: tmux refuses a nested client while $TMUX is set and prints
  "sessions should be nested with care, unset $TMUX to force". The session
  board and the desktop client copy the daemon's string verbatim, so the paste
  target's environment decided whether the command worked. Unsetting TMUX for
  the child process is the form tmux itself points at, and the remote part of
  the SSH command moves with it rather than being patched separately.

### Evidence

- A private-socket tmux 3.6 probe typed into a pane of the same server: the old
  form was refused with exit 1 and no client, `env -u TMUX` attached, and the
  `-r` variant attached read-only.
- The repository local-fast gate
  (`bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`) passed on the
  fix branch.

### Links

- Issue #5257
