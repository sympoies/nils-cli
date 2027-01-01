## 2027-01-01 - Read cumulative RustSec audit reports
<!-- devlog-id: 2027-01-01-rustsec-cumulative-reports -->

### Result

- The scheduled audit reads every JSON line and stops if a denied advisory is missing.

### Why / context

- With RUSTSEC-2026-0752 open, cargo-deny 0.22.3 emitted three cumulative reports.
  Only the third contained the affected zbus version. Parsing stdout as one document
  stopped issue creation.

### Evidence

- The regression test preserves the three report boundaries from the parent of #5688.
  See [#5537](https://github.com/sympoies/nils-cli/issues/5537).
