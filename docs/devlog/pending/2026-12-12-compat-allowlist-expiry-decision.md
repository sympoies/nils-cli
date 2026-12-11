## 2026-12-12 - Record per-slice decision for compat allowlist rows expiring 2026-12-31
<!-- devlog-id: 2026-12-12-compat-allowlist-expiry-decision -->

### Result

- The 90 `own-compat-allowlist.toml` rows that expired 2026-12-31 now carry the
  recorded per-slice decision: N4/N5/N6/N8 to 2027-06-30; N9, N10, N11, N12 to
  2027-03-31; the external notice row to 2027-05-31; the two N3 gate-resources
  rows are reclassified `current-contract` (2027-11-30).

### Why / context

- None of the owning slices can land before 2026-12-31; each is blocked on
  evidence outside this repository. Each date remains a hard stop with no
  automatic extension, and the existing 14-day pre-expiry warning shows the next
  rollover two weeks ahead.

### Evidence

- Decision: <https://github.com/sympoies/nils-cli/issues/4281#issuecomment-7630876467>
- `bash scripts/ci/tests/own-compat-audit.test.sh` and
  `bash scripts/ci/own-compat-audit.sh` pass with no WARN.
