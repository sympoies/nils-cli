## 2026-12-11 - forge-cli quoted test-changes lines escape bidi and zero-width characters
<!-- devlog-id: 2026-12-11-quoted-lines-bidi-escape-4310 -->

### Result

- The `test_changes_undeclared` diagnostic now escapes bidi, zero-width and
  other invisible format characters in the quoted rejected `## Test changes`
  lines (alongside the existing C0/C1 control-character escaping), and
  truncation backs off to the last complete escape sequence at the
  120-character bound, so no split `\u{...}` fragment is emitted.
- Visible Debug syntax characters (quote, backslash) stay plain, so JSON-body
  and path quoting in the diagnostic is unchanged; the 5-line cap, the
  120-character bound and the accepted declaration forms are unchanged.

### Why / context

- Follow-up to #4291 (#4310): the #4291 sanitizer escaped only C0/C1 control
  characters, so bidi characters (for example U+202E) could reorder a quoted
  line and zero-width characters (for example U+200B, U+FEFF) could hide
  characters in the terminal and the JSON payload; and truncation was applied
  to the escaped string, so a line could be cut inside a `\u{...}` sequence,
  leaving a broken or ambiguous fragment.

### Evidence

- Tier A (bug-fix): the two new acceptance tests in
  `crates/forge-cli/src/ops/pr_review_handoff/test_integrity/declaration_tests.rs`
  were recorded failing first against the pre-fix `quoted_line`
  (`bidi_and_zero_width_characters_in_quoted_lines_are_escaped` and
  `truncation_backs_off_to_the_last_complete_escape`, exit 101, see
  `.test-first-evidence/red-run-declaration-tests.log`), then pass after the
  fix (8/8 declaration tests green).
- `cargo nextest run --profile ci -p nils-forge-cli --lib` passes on the fixed
  tree (1247 passed; `repo_push_default::tests::identity_bounded_git_errors_redact_the_selected_credential`
  is a pre-existing workspace-parallel flake that failed once on the base and
  passes on retry and in the final run; it is unrelated to this change).
- Local-fast gate run 1 failed two `auth_recovery` tests with
  `provider environment was not consumed`: the ambient
  `CLAUDE_CODE_MAX_CONTEXT_TOKENS`/`ANTHROPIC_*` environment variables make
  `claude_environment` wait for a transport file that the `fake_tmux` fixture
  never consumes. Isolation experiments (dirty vs clean env, see
  `.test-first-evidence/isolation-*.log`) prove the env dependence; the same
  fixture defect is fixed upstream on `main` by e0ca1ad19 (PR #4608,
  closes #4603), and the clean-env rerun does not reproduce it.
- Local-fast gate run 2 (clean env) ran the full workspace lane green
  (12115/12115 passed) and then failed only at the final env-guard stage:
  `test-env-isolation-guard.sh` poisons the environment (`env -i` with
  sentinels) and 8 `nils-agent-session` `agy::resume_tests` fail there with
  `the recorded tmux runtime identity could not be established`
  (`runtime-identity-unavailable`). A targeted rerun with
  `ENV_GUARD_KEEP=1` reproduces it deterministically. This is the pre-existing
  open issue #4612 (fails on `main` GitHub CI too; separate work is in flight
  there); this diff touches only `forge-cli` and cannot affect
  `nils-agent-session`. The env-guard stage is not a PR required check.
