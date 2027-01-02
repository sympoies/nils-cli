## 2027-01-02 - Tolerate small coarse-clock mtime lag in receipt dispatch_time
<!-- devlog-id: 2027-01-02-issue-5773-dispatch-time-clock-lag -->

### Result

- Allowed up to 100 ms of coarse filesystem clock lag before recorded_at in
  serve/prompt_receipts/evidence.rs dispatch_time while clamping the returned
  timestamp to at least recorded_at so the freshness floor is unchanged.
- Kept .claude and .native-dispatch JSON schemas unchanged so earlier evidence
  files remain readable and v1.47.20 reads files written by the new version.

### Why / context

- When dispatch occurs just after a second boundary, coarse filesystem
  timestamps can land in the previous second and cause dispatch_time to return
  None permanently, leaving receipts unknown.

### Evidence

- Pre-fix red recorded with test-first-evidence:
  claude_transcript_confirms_when_evidence_mtime_lags_across_second_boundary
  and settle_codex_idle_refusal_tolerates_small_evidence_mtime_lag failed
  before the fix.
- Post-fix validation: 138/138 focused prompt_receipts tests (transcript,
  settle, ownership, shell_escape, slash_command, native_reconciliation,
  rebind_history) passed, and 10/10 stress iterations (40 runs) of the four
  receipt tests named in #5773 passed under load.

### Links

- Refs #5773
- Refs #4949
