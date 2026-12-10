## 2026-12-11 - agent-session: wake a Claude Stop that left a tool call open
<!-- devlog-id: 2026-12-11-claude-stop-open-tool-wake-4606 -->

### Result

- Guarded wake admission after a qualifying Claude `Stop` now takes the bounded
  live `claude agents --json` sample even when a tool call of that turn never
  reported a result (interrupt or manual denial). The idle sample records the
  turn-end closure and the read view settles to `waiting`. A Stop with
  background tasks stays refused.

### Why / context

- The wake path (`stopped_claude_idle`) rejected any open tool call before
  sampling, so such a turn showed `unknown` / `completion_evidence_missing`
  after 300 s, and every mailbox wake was refused until a client polled serve
  or someone typed into the session. `clear --wait-idle` already handled this
  case (#4369).

### Evidence

- New test `stop_with_an_open_tool_call_is_woken_after_one_live_idle_sample`
  failed on main with `send-session-not-idle` and passes with the fix;
  `stop_with_background_tasks_and_an_open_tool_call_stays_refused` pins the
  retained refusal.

### Links

- <https://github.com/sympoies/nils-cli/issues/4606>
