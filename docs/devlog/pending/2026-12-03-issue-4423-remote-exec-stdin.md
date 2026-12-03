## 2026-12-03 - Forward remote exec standard input
<!-- devlog-id: 2026-12-03-issue-4423-remote-exec-stdin -->

### Result

- Exec forwards non-terminal standard input to the remote command.

### Why / context

- Discarding piped input silently could lose data while reporting success.

### Evidence

- The fake SSH integration test reproduces the loss before the fix and verifies
  exact bytes afterward.

### Links

- <https://github.com/sympoies/nils-cli/issues/4423>
