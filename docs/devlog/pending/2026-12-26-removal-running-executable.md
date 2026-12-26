## 2026-12-26 - Keep worktree removal working across a macOS relink
<!-- devlog-id: 2026-12-26-removal-running-executable -->

### Result

- On macOS, git-cli resolves its process supervisor from the file that is
  running (proc_pidpath) instead of the launch path. worktree remove now
  completes when a package upgrade relinks bin/git-cli while the removal fence
  is probing.

### Why / context

- macOS current_exe returns the launch path. Each bounded probe resolved it
  again, so an upgrade that unlinked the symlink for a moment made removal
  refuse with removal-proof-unavailable and reason NotFound. Linux already
  reads the running file through /proc. If the upgrade also deletes the running
  version's file, removal still refuses and keeps the worktree.

### Evidence

- The new macOS integration test launches git-cli through a symlink that an
  early probe deletes. It failed with exit 65 and NotFound before the change
  and passes after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/5128>
