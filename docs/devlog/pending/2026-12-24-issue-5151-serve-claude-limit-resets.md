## 2026-12-24 - Serve the Claude limit resets in provider usage
<!-- devlog-id: 2026-12-24-issue-5151-serve-claude-limit-resets -->

### Result

- A Claude entry of `GET /usage/v1` carries `limit_resets` from
  `claude-cli diag rate-limits`: both reset programs, and each grant with its
  count and expiry. Grant ids stay on the host.
- A block that is older than the read has `limit_resets_stale: true` and
  `limit_resets_checked_at`. A failed refresh keeps the last block that way.

### Why / context

- The diag command returned the block, but the serve projection never read it.
  A client that reads usage from serve could not show a ready reset.
- An account whose own refresh fails keeps its block only while the provider
  read is less than 600 seconds old, the same limit that hides old windows.

### Evidence

- Four of the five new `serve_usage_v1` tests failed before the change. The
  fifth pins that an entry without a block keeps its shape.

### Links

- <https://github.com/sympoies/nils-cli/issues/5151>
