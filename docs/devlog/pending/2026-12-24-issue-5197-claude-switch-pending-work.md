## 2026-12-24 - Idle Claude account switches wait for work a restart would drop
<!-- devlog-id: 2026-12-24-issue-5197-claude-switch-pending-work -->

### Result

- A Claude account switch now stays queued for two more reasons.
  input_unacknowledged covers input agent-session just delivered that has not
  started a turn, for at most 15 seconds. background_tasks_running covers
  background tasks reported by the final Stop of a completed turn, recorded as
  last_turn.background_tasks_present. If the 15 seconds end without a turn, the
  switch applies and claude_account.unanswered_input lists the dropped input.

### Why / context

- Claude reports waiting before it acknowledges a delivered prompt, and
  idle_prompt completes a turn whose background tasks still run. Restarting in
  either window lost the prompt or killed the tasks, and Claude did not start a
  turn after resume, so the session went silent. Waiting was chosen over
  replaying input after the switch because a replay could run a prompt twice. A
  failed turn does not wait: its account may be unable to handle the result.

### Evidence

- With a disposable session on the released binary, a switch 0 to 0.4 seconds
  after a send lost the prompt in three of three tries, and a switch during a
  background sleep killed it without a follow-up turn. The new tests in
  serve/tests/account_switch/pending_work.rs failed on the unchanged code
  because the switch was applied at once.

### Links

- <https://github.com/sympoies/nils-cli/issues/5197>
