## 2026-12-09 - Record in-TUI Claude clear as a continuity link
<!-- devlog-id: 2026-12-09-issue-4534-in-tui-clear-link -->

### Result

- A Claude /clear typed in the provider TUI (SessionStart source=clear from the
  session's own runtime) now records the same clear continuity link as
  agent-session clear
- agent-session board forwards the aggregator's bounded 409 reason and recovery
  hint instead of a fixed string

### Why / context

- Consumers that follow continuity links lost the session across an in-TUI
  clear; the board hid the aggregator's recovery hint
- A new conversation without clear evidence is still never linked

### Evidence

- Tier A: both new tests failed by assertion on main and pass
  (`cargo nextest run -p nils-agent-session --lib native_clear_link` and
  `--test board_relay aggregator_incarnation_conflict`); `board_relay` 88 of 88
- `cargo clippy -p nils-agent-session --all-targets -- -D warnings`,
  `scripts/ci/file-size-audit.sh --strict` and the docs audits pass
- `--local-fast` workspace run: 61 failures, none from this change. The
  macos-agent, fzf-cli, forge-cli, nils-common and workflow-primitives ones are
  in untouched crates; the agent-session ones passed alone except
  `tmux_read_cache::mutating_routes_advance_the_read_cache_generation`, which
  also fails on origin/main on this host
- Assumed edge hint shape: `error.hint`, else `error.details.hint`
