## 2027-01-01 - Restore missing files from larger worktree listings
<!-- devlog-id: 2027-01-01-worktree-recovery-listing-5607 -->

### Result

- Recovery accepts up to 32 MiB of combined output for the recursive tree
  listing and rejects unterminated records before installing files.

### Why / context

- The shared 8 MiB probe limit could leave a registered checkout missing files
  after interrupted removal.

### Evidence

- The temporary worktree regression combines a real snapshot with synthetic
  gitlinks and checks surviving edits, restoration and in-place guidance.

### Links

- <https://github.com/sympoies/nils-cli/issues/5607>
