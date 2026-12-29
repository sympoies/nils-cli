## 2026-12-28 - Local-endpoint Claude sessions link the global instructions
<!-- devlog-id: 2026-12-28-issue-5435-local-claude-global-instructions -->

### Result

- A local-endpoint Claude session's private config directory now symlinks
  CLAUDE.md and rules/ from ~/.claude on start, resume and restart, after
  validation; existing entries are never replaced.

### Why / context

- The private CLAUDE_CONFIG_DIR stops Claude Code from loading the user's
  global instructions. With Claude Code 2.1.354, links were enough: the global
  file, a relative @ import inside it and a rule all reached the model request,
  so no import file is needed.

### Evidence

- Red then green agent-session regression test; focused local_claude and
  runtime_environment tests, Clippy, fmt and docs checks. A released-binary
  check on a real local session is still open.

### Links

- <https://github.com/sympoies/nils-cli/issues/5435>
