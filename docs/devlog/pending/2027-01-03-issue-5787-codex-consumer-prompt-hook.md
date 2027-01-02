## 2027-01-03 - Reviewed Codex consumer prompt hooks behind the trusted dispatcher
<!-- devlog-id: 2027-01-03-issue-5787-codex-consumer-prompt-hook -->

### Result

- `agent-hook setup --consumer` registers, replaces and removes one reviewed
  program that receives the original `UserPromptSubmit` payload in selected
  managed Codex sessions.
- Selection reads `launch_env` from the session record of the current runtime.
  Every registration change needs the reviewed plan digest.

### Why / context

- Codex trust covers the event, matcher, command text and timeout. On codex-cli
  0.162.1 and 0.180.0, changed file content at the same path stays trusted.
  `agent-hook` therefore keeps its own content approval and checks it before
  each run, and registration leaves the Codex configuration unchanged.
- The process environment cannot select a session: a shared tmux server or a
  parent session can leak a variable into an unselected one.

### Evidence

- `crates/agent-hook/tests/consumer_hook.rs`: the delivery test failed first
  with no payload received, then passed.
- The released codex-cli 0.162.1 and 0.180.0 binaries drove a build of the
  change in disposable homes with a mock model server and without
  `--dangerously-bypass-hook-trust`. Session records were synthetic; a real
  managed session is a post-release check.

### Links

- Refs #5787
- Refs sympoies/agent-runtime-kit#344
