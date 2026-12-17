## 2026-12-17 - Catalog discovery scan deadline gains a tuning variable
<!-- devlog-id: 2026-12-17-issue-4411-preview-scan-deadline -->

### Result

- The preview discovery catalog scan reads
  AGENT_SESSION_HISTORY_CATALOG_SCAN_MAX_DURATION_MS (built-in default
  unchanged: 2 s), so a throttled or slow host can finish discovery. The
  preview_io counting test sets the variable and now passes under a 25% CPU
  quota with its assertions unchanged; a new counting-test stage pins that an
  unknown Codex object source forces full discovery instead of a cache hit.

### Why / context

- The #4405 discovery cache never stores a truncated scan, so a 2 s deadline
  that a 3000-file scan exceeds on a throttled runner made every warm preview
  re-run full discovery. The deadline does not change the selection proof, so
  the variable is intentionally absent from the discovery-cache stamp.

### Evidence

- Tier A red under systemd-run CPUQuota=25% recorded via test-first-evidence
  (exit 101; 19 over-budget warm stages); green twice under the same quota
  (106.89 s, 92.12 s) and once at full speed (31.61 s) after the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/4411>
