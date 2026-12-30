## 2026-12-30 - Expose the emergency shell foreground command in shell.v1
<!-- devlog-id: 2026-12-30-issue-4994-shell-foreground-command -->

### Result

- Added the optional, nullable foreground_command field to the
  agent-session.shell.v1 projection: the tmux pane's current foreground command
  (pane_current_command), reported as a string while a foreground command runs
  and null when the shell is stopped or the daemon cannot read it. Documented
  the field as optional in serve-api-v1.md.

### Why / context

- Web clients attaching to the daemon-owned emergency shell could not tell a
  plain prompt from an interactive program in the foreground, so a typed line
  could go to that program without warning. Per the decided scope in #4994 the
  field carries the raw tmux value and no server-side classification; clients
  decide how to treat the name.

### Evidence

- cargo nextest run -p nils-agent-session --lib -E
  'test(serve::shell::tests::)' passed 9 of 9, covering a shell at its prompt,
  another program in the foreground, and the unreadable/stopped cases. The
  declared local-fast gate ran with ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN,
  ANTHROPIC_BASE_URL and CLAUDE_CODE_MAX_CONTEXT_TOKENS removed from the
  environment because inherited provider endpoint variables break agent-session
  test fixtures (tracked in #5568).

### Links

- <https://github.com/sympoies/nils-cli/issues/4994>
