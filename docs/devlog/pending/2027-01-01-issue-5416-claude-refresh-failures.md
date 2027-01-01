## 2027-01-01 - Distinguish a refused Claude refresh token from an inconclusive exit
<!-- devlog-id: 2027-01-01-issue-5416-claude-refresh-failures -->

### Result

- The refresh commands reserve refresh-rejected for explicit refusal and report
  other nonzero exits as refresh-failed with a fixed reason.

### Why / context

- Callers may block a profile on rejection. Silence and network errors cannot
  prove refusal, and forwarding client diagnostics could disclose credentials.

### Evidence

- Stub exchanges reproduced seven failing assertions before the fix. All eleven
  focused refresh tests passed after it, including redaction, a single exchange
  per attempt and rotated login recovery.

### Links

- <https://github.com/sympoies/nils-cli/issues/5416>
