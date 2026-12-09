## 2026-12-09 - codex credential mirror keeps refresh tokens
<!-- devlog-id: 2026-12-09-codex-mirror-refresh-token-4549 -->

### Result

- The active-to-profile mirror, auth sync, auth use and rate-limits no longer
  replace a stored login that has a refresh token with an active file that has
  none (empty, missing or access-only placeholder), nor with an older
  refresh-capable file when last_refresh orders both
- Each refused profile is reported with its own reason
  (active-missing-refresh-token, active-older-than-secret); auth save --yes
  refuses the same downgrade with refresh-token-downgrade-refused
- diag rate-limits --no-refresh-auth no longer mirrors the active file, so a
  read-only usage poll writes no credential file

### Why / context

- A copy of the active file over every same-identity profile erased refresh
  tokens whenever the active file was access-only

### Evidence

- Tier A: persistence, rate_limits_all and auth_save tests failed by assertion
  before the fix and pass (cargo test -p nils-common -p nils-codex-cli)

### Links

- sympoies/nils-cli#4549

### Follow-ups

- auth remove and the usage write-back race are tracked in
  sympoies/nils-cli#4552
