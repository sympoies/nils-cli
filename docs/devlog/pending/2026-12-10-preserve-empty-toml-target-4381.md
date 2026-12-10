## 2026-12-10 - agent-hook: pin the empty TOML target preservation branch
<!-- devlog-id: 2026-12-10-preserve-empty-toml-target-4381 -->

### Result

- Added `codex_removal_preserves_shared_empty_toml_target` to
  `crates/agent-hook/tests/symlink_dispatch_probe.rs`: a linked, empty
  `config.toml` target survives `setup --remove` as an empty file with its
  mode intact, the TOML counterpart of the JSON `{}` preservation case.

### Why / context

- The security review of #4370 tracked the gap in #4381: the non-JSON branch
  of `preserve_empty_targets` had no test, so a regression that deleted an
  emptied linked TOML target, or wrote JSON content into it, would have
  shipped unnoticed.

### Evidence

- Focused run `cargo test -p nils-agent-hook --test symlink_dispatch_probe`:
  8/8 passed against unchanged behavior.
- Mutation check: restricting the branch to `.json` extensions fails the new
  test's target-preservation assertion; the mutation stayed out of the diff.

### Links

- <https://github.com/sympoies/nils-cli/issues/4381>
