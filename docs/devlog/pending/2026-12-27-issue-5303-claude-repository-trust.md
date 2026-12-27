## 2026-12-27 - Verify repository trust for isolated Claude starts
<!-- devlog-id: 2026-12-27-issue-5303-claude-repository-trust -->

### Result

- Isolated launches can use trust recorded at the main Git root. A linked
  checkout must match the registration in that repository. The repository trust
  dialog now fails startup and triggers pane cleanup.

### Why / context

- Claude Code stores a single repository decision even when started in a
  subfolder or linked worktree. The launcher missed that decision and could
  report the dialog as a ready composer.

### Evidence

- Three regressions failed before the fix. Claude Code 2.1.354 reached the
  composer for all three trusted locations and stopped with no remaining
  provider pane for all three untrusted locations.

### Links

- <https://github.com/sympoies/nils-cli/pull/5333>
