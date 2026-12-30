## 2026-12-30 - Wait for provider readiness on explicit resume
<!-- devlog-id: 2026-12-30-explicit-resume-readiness -->

### Result

- CLI and HTTP resume report early provider exit separately from an unconfirmed
  prompt and leave a slow runtime alone.

### Why / context

- Releasing the launch gate only lets the provider start. Explicit resume
  checks the new runtime after unlocking so hooks can publish readiness and
  other relaunch paths keep their own checks.

### Evidence

- A synthetic provider exited with status 17 while the original CLI returned
  success. Private tmux tests exercise Claude and Codex through CLI and HTTP.

### Links

- <https://github.com/sympoies/nils-cli/issues/5530>
