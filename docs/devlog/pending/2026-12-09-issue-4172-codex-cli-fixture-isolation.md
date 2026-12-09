## 2026-12-09 - isolate the codex-cli Git fixture with the shared helper
<!-- devlog-id: 2026-12-09-issue-4172-codex-cli-fixture-isolation -->

### Result

- The one direct Git call in the codex-cli execution-capsule integration tests
  now runs through nils_test_support::fixture::Fixture::git_command, so the
  fixture git init uses the private temp directory, hermetic child environment,
  and signing-disabled Git config shared by the other migrated crates.
- The codex-cli row is removed from the fixture-isolation allowlist; the audit
  passes with the shrunken allowlist and its regression suite.

### Why / context

- Issue #4172 tracks moving remaining host-inheriting test fixtures to the
  shared isolation helper; codex-cli held the smallest remaining allowlist
  group (one entry).

### Evidence

- cargo test -p nils-codex-cli at the gate thread count
  (RUST_TEST_THREADS=2): 432/432 integration tests and 105 unit tests pass.
  Under default parallelism agent_prompt_refreshes_remote_auth_before_codex_exec
  flakes; it fails identically on unmodified origin/main and passes standalone
  (pre-existing parallel env interference, unrelated to this change).
- fixture-isolation-audit ok with the shrunken allowlist; its 4 regression
  tests pass; cargo fmt --all and the strict file-size audit pass; the file
  stays at its baselined line count; crate clippy and the gate's workspace-wide
  clippy pass. The local-fast workspace test run stops on the known #4518
  restart::tests::auth_recovery_tests failure in nils-agent-session, a crate
  this change does not touch.

### Links

- Refs <https://github.com/sympoies/nils-cli/issues/4172>
