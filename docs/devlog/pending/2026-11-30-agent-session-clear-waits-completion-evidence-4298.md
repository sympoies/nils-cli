## 2026-11-30 - agent-session: clear --wait-idle waits on completion-evidence-pending (#4298)
<!-- devlog-id: 2026-11-30-agent-session-clear-waits-completion-evidence-4298 -->

### Result

- completion-evidence-pending is waitable under clear --wait-idle like working;
  stopped, permission-prompt and needs-input still refuse at once; the
  lifecycle runbook names the waited states

### Why / context

- A clear requested at the end of a Claude turn refused immediately because the
  state that follows every Stop was not waitable

### Evidence

- Red: cargo nextest run -p nils-agent-session --lib wait_idle_absorbs
  clear_wait_idle_waits_for failed 2 of 2 (immediate session-state-mismatch, no
  /clear submitted). Green: clear_ and wait_idle tests, 29 passed; a clear
  waits through a missing idle proof and submits once it is observed

### Links

- <https://github.com/sympoies/nils-cli/issues/4298>
