## 2027-01-01 - auto_resume view names the capacity chain and its last failed turn
<!-- devlog-id: 2027-01-01-issue-5572-auto-resume-chain-view -->

### Result

- The auto_resume view adds recovery_chain_id and last_failed_turn_id while a
  capacity recovery chain exists, and exhaustion now records the final failed
  turn and revision.

### Why / context

- A client could not tell which chain ended or which turn failed last. The
  exhaustion branch returned before updating the blocked turn. The chain id is
  random and shares the lifetime of the attempt budget.

### Evidence

- Red then green focused nextest cases in auto_resume for five attempts plus a
  final failure, and for a state file without a chain id.

### Links

- <https://github.com/sympoies/nils-cli/issues/5572>
