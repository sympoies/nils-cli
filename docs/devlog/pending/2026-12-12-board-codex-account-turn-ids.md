## 2026-12-12 - agent-session board projects codex_account and turn ids
<!-- devlog-id: 2026-12-12-board-codex-account-turn-ids -->

### Result

- Board records now carry `codex_account` (`state`, `revision`, optional `selected_account`,
  `applied_runtime_id`, `next`), `turn_state.last_turn.provider_turn_id`,
  `turn_state.last_turn.completed_at` and `turn_state.current_turn.provider_turn_id`,
  with the same names and shapes as `list` rows.

### Why / context

- A consumer moving from per-host `list` to the board could not identify a failed turn across
  polls or detect a Codex account switch. The fields come from the same serialized session view;
  `list` output is unchanged.

### Evidence

- Board unit and integration contract tests; `scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` passes.
