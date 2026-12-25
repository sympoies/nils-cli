## 2026-12-25 - Fail agy turns that end with a quota error
<!-- devlog-id: 2026-12-25-issue-5111-agy-quota-turn-failure -->

### Result

- An agy turn that ends with a quota error is recorded as failed with
  usage_exhausted and last_turn.usage_resets_at, also while a background
  command is still open. A guarded send reports agy-quota-exhausted with the
  reset time, and the mailbox wake receipt carries the same reason. A clear
  whose initial prompt meets the quota error reports it with prompt_sent true.
  Nothing is sent again automatically.
- An agy turn that is still open when its runtime exit is observed is shown as
  failed instead of working.

### Why / context

- The bridge counted the quota text of agy as provider work, so a quota-only
  turn was recorded as completed. With an open tool call the response closed
  the bridge without a terminal event, and the turn stayed working.
- The text that agy sends over ACP differs from its worker log line. It depends
  on the error details of the backend, so the design document records the
  measured forms and their order.

### Evidence

- Frames from the agy 1.6.4 ACP server against a loopback backend that returned
  HTTP 429, with a synthetic login. The four new bridge tests failed before the
  fix. The built binary with the same agy and backend then reported the failure
  and the reset time for a quota-only turn and for a turn with a background
  command.

### Links

- <https://github.com/sympoies/nils-cli/issues/5111>
