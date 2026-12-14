## 2026-12-14 - git-cli worktree remove: back up unique content and list ignored files
<!-- devlog-id: 2026-12-14-issue-4210-worktree-remove-unique-backup -->

### Result

- The removal backup cap now covers unique content only: tracked modifications
  and untracked non-ignored files. Unchanged tracked content stays preserved
  through HEAD and no longer counts toward worktree.backupMaxBytes.
- Ignored files are listed by name and size in the removal record
  (backup_ignored_files / backup_ignored_bytes in the receipt; ignored_files /
  ignored_bytes in the snapshot commit message), never copied, never counted
  toward the cap, and never subject to acknowledgment. The enumerated listing
  is bounded (first 128 paths, sorted); the record always carries the full
  aggregate ignored count and byte total and states when the list is
  truncated, so the snapshot message stays far under the 8 MiB bounded-read
  limit that restore, backup listing, and prune enforce.
- The ignored inventory is best-effort: a probe overflow, timeout, or Git
  failure degrades to a warning and an empty listing, and non-UTF-8 ignored
  names render lossily. Ignored content is regenerable and never refuses a
  removal; the unique-content path stays fail-closed.
- Any recorded gitlink (submodule) fails closed with
  "snapshot does not preserve nested repositories or submodules": the nested
  Git directory lives under the target and removal deletes it, so refs that
  exist only inside the submodule would be lost even when the parent records
  nothing unique.
- Over-cap unique content keeps the existing
  removal-backup-acknowledgment-required refusal; ownership, holder,
  default-branch, and eligibility guards are unchanged.
- The capture inventory reads raw NUL-separated bytes through bounded probes
  (tracked modifications, untracked non-ignored files, and ignored files), so
  non-UTF-8 paths survive; the modification diff disables rename detection and
  the capture path no longer calls git status --porcelain.

### Why / context

- #4210: the old whole-tree inventory let unchanged tracked content that HEAD
  already preserves push stale worktrees over the cap, forcing acknowledgment
  for content removal does not put at risk, while ignored build output went
  unmentioned.

### Evidence

- New acceptance fixture (committed dataset above the cap, ignored 4 KiB build
  artifact, small untracked note): refused with
  removal-backup-acknowledgment-required on the baseline, succeeds without
  acknowledgment after the fix; the note and tracked content restore and the
  ignored artifact is listed only.
- safe_removal integration suite: 43/43 green. The two large-omission tests
  were updated for the unique-content cap: with a 1-byte cap one written file
  now fits, so paths.len() - 1 files are omitted.
- The removal_atomicity proof-failure fault injection moved from the removed
  status --porcelain inventory call to the backup inventory's modification
  diff, matched by its unique -c diff.renames=false argument; all 9
  removal_atomicity tests are green and the deleted-untracked-omission
  acceptance still reports the over-cap untracked file.
- Review repair (head 9745c94b findings): four regressions were written first
  and failed on 9745c94b, then passed on the repaired head — 40k ignored
  files whose embedded listing exceeds the 8 MiB read bound (restore failed
  with removal-proof-unavailable before the bounded listing), a non-UTF-8
  ignored name (refused before the lossy rendering), an injected ignored-
  inventory failure (refused before the best-effort warning), and a submodule
  with a side-branch-only commit (removed with exit 0 before the gitlink
  refusal, destroying the nested ref).
- Second review round (deef2aeb finding): a 36,000-file tracked tree put the
  stage listing over the 8 MiB probe bound, and the gitlink check buffered it
  and refused every removal; the scan now streams the index within a deadline
  and stops at the first gitlink instead. Two regressions were written first
  and failed on deef2aeb (both worktree shapes refused with index inventory
  unavailable), then passed on the repaired head. The ignored-inventory
  degradation now sets an explicit ignored_inventory_unavailable flag in the
  snapshot record, and the spec states that a clean, reachable removal makes
  no record and lists nothing.
- Third review round (aa592f97 finding): a shimmed Git descendant holding the
  scan's output pipes stalled the streaming gitlink scan past its deadline
  and hung the record-cap case indefinitely while holding the worktree
  lifecycle lock; the scan now spawns Git as its own process-group leader,
  kills the whole group on every early exit, and bounds its stderr-drain
  wait by the same deadline, so a holder that outlives the deadline is
  abandoned and only a failure detail can lose its stderr text. Two
  regressions were written first and failed on aa592f97 (the removal was
  still running at a 40 s wall-clock bound in both the deadline and
  record-cap shapes), then passed on the repaired head: each returns the
  fail-closed refusal within the bound and its retry removes the worktree,
  proving the lock releases. The removal_atomicity suite is now 11/11.
- Merge-queue repair round (macOS full-validation failure): the new
  non-UTF-8 ignored-name regression failed on macOS because macOS refuses
  non-UTF-8 path bytes at the syscall layer, so the fixture cannot create
  the name there. The test is now gated to Linux with the same
  `#[cfg(target_os = "linux")]` pattern the existing non-UTF-8 adoption
  tests use; Linux coverage is unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4210>
