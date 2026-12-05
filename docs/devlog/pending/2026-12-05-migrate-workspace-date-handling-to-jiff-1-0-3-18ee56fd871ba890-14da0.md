## 2026-12-05 - Migrate workspace date handling to Jiff 1.0.3
<!-- devlog-id: 2026-12-05-migrate-workspace-date-handling-to-jiff-1-0-3-18ee56fd871ba890-14da0 -->

### Result

- Workspace callers use the Jiff 1.0 date-time API and the lockfile resolves
  Jiff 1.0.3.

### Why / context

- jaq-std 3.0.4 still requires Jiff 0.2 for date filters. The four exact
  duplicate-version exceptions can be removed when jaq-std adopts Jiff 1.

### Evidence

- The isolated candidate passed the locked workspace all-target check, the
  nils-common and nils-provider-resume unit suites, and the cargo-deny audit.

### Links

- <https://github.com/sympoies/nils-cli/pull/4451>
