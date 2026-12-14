## 2026-12-14 - git-cli worktree remove: back up unique content and list ignored files
<!-- devlog-id: 2026-12-14-issue-4210-worktree-remove-unique-backup -->

### Result

- The removal backup cap now covers unique content only: tracked modifications
  and untracked non-ignored files. Unchanged tracked content stays preserved
  through HEAD and no longer counts toward worktree.backupMaxBytes.
- Ignored files are listed by name and size in the removal record
  (backup_ignored_files / backup_ignored_bytes in the receipt; ignored_files /
  ignored_bytes in the snapshot commit message), never copied, never counted
  toward the cap, and never subject to acknowledgment.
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
- safe_removal integration suite: 38/38 green. The two large-omission tests
  were updated for the unique-content cap: with a 1-byte cap one written file
  now fits, so paths.len() - 1 files are omitted.
- The removal_atomicity proof-failure fault injection moved from the removed
  status --porcelain inventory call to the backup inventory's modification
  diff, matched by its unique -c diff.renames=false argument; all 8
  removal_atomicity tests are green and the deleted-untracked-omission
  acceptance still reports the over-cap untracked file.

### Links

- <https://github.com/sympoies/nils-cli/issues/4210>
