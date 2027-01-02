## 2027-01-03 - Separate repository protection from ordinary API writes
<!-- devlog-id: 2027-01-03-separate-repository-protection-from-ordinary-api-writes-18f70fdf6a8ebafd-2d0a13 -->

### Result

- Require an explicit protection_write operation for a changed ruleset. Keep
  previews read-only and refuse raw protection writes during replay.

### Why / context

- A profile used for issue and pull request work could also replace a ruleset
  when its credential had administrative access.

### Evidence

- The fake provider accepted a ruleset PUT under api_write before the change.
  The regression fixture now checks the denial and the absence of a PUT.

### Links

- Refs #2940
