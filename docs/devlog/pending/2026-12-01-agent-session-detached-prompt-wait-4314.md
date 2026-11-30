## 2026-12-01 - agent-session: finish claimed prompt attempts after client disconnect (#4314)
<!-- devlog-id: 2026-12-01-agent-session-detached-prompt-wait-4314 -->

### Result

- A keyed prompt attempt that waits for Claude compaction runs detached from
  the request and always reaches a terminal receipt: submitted after one paste,
  refused/claude-compaction-in-progress past the bound, or
  refused/prompt-attempt-abandoned after a restart; a same-key retry during the
  wait returns pending (HTTP 202) and never pastes twice; a session holds at
  most 8 detached attempts

### Why / context

- The 60-second compaction wait ran inside the HTTP request, so a client that
  disconnected earlier (10 s observed) left a durable claim that was never
  pasted and never resolved

### Evidence

- Red: cargo nextest run -p nils-agent-session --lib disconnected_client
  same_key_retry_during failed 3 of 3 (no terminal receipt after the
  disconnect; retry returned outcome-unknown instead of pending). Green: those
  three plus the waiting-marker restart, no-marker and bound tests and the
  existing compaction queue tests, 9 passed; two unrelated serve tests
  (queued_claude_switch_applies_after_stop_and_structured_idle,
  serve_created_codex_without_prompt_settles_from_primary_idle_response) fail
  identically on base, host-side

### Links

- <https://github.com/sympoies/nils-cli/issues/4314>
