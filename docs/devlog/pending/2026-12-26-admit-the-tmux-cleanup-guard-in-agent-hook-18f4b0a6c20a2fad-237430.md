## 2026-12-26 - Admit the tmux cleanup guard in agent-hook
<!-- devlog-id: 2026-12-26-admit-the-tmux-cleanup-guard-in-agent-hook-18f4b0a6c20a2fad-237430 -->

### Result

- The compiled v1 allowlist maps `block-unsafe-tmux-cleanup` to
  `block-unsafe-tmux-cleanup.py`.

### Why / context

- The runtime kit must wait for a release containing this entry before
  registering the guard. An unknown handler invalidates the policy bundle.

### Evidence

- The synthetic dispatch test initially returned handler-id-unsupported. It now
  reports the fixture block, and the allowlist parity tests pass.

### Links

- <https://github.com/sympoies/agent-runtime-kit/issues/587>
