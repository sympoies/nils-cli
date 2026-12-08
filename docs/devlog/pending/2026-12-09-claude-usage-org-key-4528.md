## 2026-12-09 - claude-cli usage cache keyed by account and organization
<!-- devlog-id: 2026-12-09-claude-usage-org-key-4528 -->

### Result

- Usage responses and rate-limit cooldowns are keyed by account UUID plus
  organization UUID, so profiles of one login in different organizations no
  longer show each other's 5h and weekly numbers

### Why / context

- The shared 60-second response cache and cooldown were keyed by account UUID
  only, so whichever profile was fetched last won for same-login profiles

### Evidence

- Tier A: usage_backoff shared_login tests failed by assertion on main and pass
  (cargo test -p nils-claude-cli, 201 integration passed)

### Links

- sympoies/nils-cli#4528

### Follow-ups

- Old account-keyed cache files are orphaned and age out; no data migration is
  needed
