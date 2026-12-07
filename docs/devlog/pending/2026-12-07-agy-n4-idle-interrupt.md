## 2026-12-07 - agy idle, completion and interrupt slice
<!-- devlog-id: 2026-12-07-agy-n4-idle-interrupt -->

### Result

- agy bridge correlates the initial prompt turn, restricted denial counts and
  terminal stop reasons into activity; interrupt cancels only the active turn
  with typed outcomes and refusals

### Why / context

- Missing evidence, open tool work, late provider work or transport loss keep
  admission closed because the prompt response is the only idle proof the
  capability inventory supports

### Evidence

- Tier A: four fake-provider bridge tests failed by assertion on main and pass
  (`cargo nextest run -p nils-agent-session --lib agy::`, 14 passed)
- `scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`: 11403 tests passed;
  the tempdir-leak probe flagged an unrelated local test
- `cargo clippy -p nils-agent-session --all-targets -- -D warnings` and
  `scripts/ci/file-size-audit.sh --strict` pass
- Live `agy` smoke left to the tester, including interrupt during a running
  tool call
