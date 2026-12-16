## 2026-12-17 - agy-cli: export margin matches agy's renewal window
<!-- devlog-id: 2026-12-17-issue-4821-agy-export-margin -->

### Result

- The default export margin drops from 600 s to 240 s, below the roughly 300 s
  window in which agy renews its login, so export no longer fails (and replica
  pulls no longer fail) for a token with 300-600 s left.

### Why / context

- agy does not renew a login with more than about 300 s left, so a 600 s margin
  ran agy without effect and then refused a still-valid token (#4821).

### Evidence

- A fixture test with 400 s left failed before the change and passes after; the
  existing refused-near-expiry case still passes.
