## 2026-11-30 - own-compat audit warns 14 days before row expiry
<!-- devlog-id: 2026-11-30-own-compat-expiry-warning-4281 -->

### Result

- `scripts/ci/own-compat-audit.sh` now prints a non-failing `WARN:` line (plus a
  `::warning` annotation under GitHub Actions) for every baseline row that
  expires within 14 days. A row at or past its expiry date still fails hard.

### Why / context

- A date rollover expired 57 rows at once and blocked every pull request.
  A warning window gives maintainers time to remove or re-decide rows before
  the hard stop. Refs #4281.

### Evidence

- Red: `bash scripts/ci/tests/own-compat-audit.test.sh` failed with
  `row expiring within 14 days warns and passes: exit 0, expected 0` because
  the audit printed only `PASS` with no `WARN` line.
- Green: the same test passes, including the new cases (row expiring in 10
  days: exit 0 with `WARN: baseline row 1: expires on ...`; row expiring in 30
  days: no warning; the existing `hard expiry` case still exits 1).
- The repository baseline (earliest expiry 2026-12-31) prints no warning today.
