## 2026-12-26 - agy-cli preserves the selected login across profile operations
<!-- devlog-id: 2026-12-26-agy-cli-preserves-the-selected-login-across-profile-operations-18f4ada316947692-7c6d -->

### Result

- Save, use, renewal, diagnostics and remote access-only transfer carry the
  selected agy file layout.
- A saved profile or an active pull can replace a missing selected file.
  The inactive file never becomes the previous login.

### Why / context

- Both provider files may exist. Using the inactive one can refresh or report
  the wrong saved profile.

### Evidence

- Six CLI regressions failed against the original reader and passed after the
  change. A loopback responder exercised live and isolated renewal.
- Two profile restores and a retry after an interrupted first pull failed
  before the recovery fix and passed afterward. A concurrent marker change
  still prevents the pull from replacing the selected login.

### Links

- Refs #5226

### Follow-ups

- Confirm marker contents, provider bytes and usage after a second sign-in.
