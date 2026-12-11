## 2026-12-11 - forge-cli: declaration files must be added in the PR, not modified
<!-- devlog-id: 2026-12-11-issue-4404-declaration-file-follow-ups -->

### Result

- Declaration file admission now requires added status; modifying an existing
  file is refused with the revive rationale (#4404 F5).
- Added a Tier A test for stale-row revival and pins for the backslash,
  two-reference, and excerpt-bound refusals (#4404 F4) plus invisible-character
  escaping at the declaration-file call site (#4404 F6).
- Updated the test-change admission spec to the added-only contract.

### Why / context

- PR #4383 review follow-up: rows written for an earlier PR could revive to
  cover findings in a PR that only edited the declaration file; the refusals
  lacked failing-test pins; BOM and bidi characters could reach error excerpts.

### Evidence

- `cargo test -p nils-forge-cli --lib declaration` — 29 passed, 0 failed after
  the fix; the pre-fix red run and mutation probes are retained in the
  delivery test-first evidence record for #4404.
- Issue #4404 findings F4, F5, and F6; spec updated in
  `crates/forge-cli/docs/specs/test-change-admission-v1.md`.
