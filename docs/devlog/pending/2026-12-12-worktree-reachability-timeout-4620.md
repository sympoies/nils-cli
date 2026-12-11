## 2026-12-12 - Separate the worktree removal reachability timeout from an unreachable HEAD
<!-- devlog-id: 2026-12-12-worktree-reachability-timeout-4620 -->

### Result

- git-cli worktree remove now probes cheap merge-base ancestry against the
  target branch, the cached origin default and the branch upstream before the
  full for-each-ref --contains scan; a bounded-probe timeout on the fallback
  scan fails with removal-backup-failed and reason reachability-timeout plus a
  best-effort ref_count instead of the generic HEAD reachability unavailable.

### Why / context

- In a repository with about 15,800 refs the containment scan took about 26 s
  and exceeded the 15 s removal probe deadline, so a slow-but-valid
  reachability check was reported as a missing HEAD and removal was refused.

### Evidence

- crates/git-cli/tests/integration/worktree/removal_atomicity.rs:
  dirty_detached_ancestor_skips_full_ref_scan,
  full_ref_scan_timeout_reports_reachability_timeout,
  unreachable_detached_head_still_snapshots;
  crates/git-cli/src/worktree/removal/backup.rs unit tests for
  reachability_failure.
- Re-anchored the conditional-removal recheck barrier in
  removal_eligibility.rs from the containment scan to the backup-phase
  config read: the cheap ancestry probe skips the scan when HEAD is
  provably reachable, while the recheck-after-sampling protection is
  unchanged.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4620>
