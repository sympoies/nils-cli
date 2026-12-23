## 2026-12-22 - Run keyed agy shell commands after the active turn
<!-- devlog-id: 2026-12-22-run-keyed-agy-shell-commands-after-the-active-turn-18f35bb7a5543d21-66f6c -->

### Result

- The authenticated shell route advertises agy_shell_v1 per session and
  dispatches once in the verified workspace.

### Why / context

- Bridge reservations exclude prompts and wakes. Receipt recovery keeps
  uncertain attempts consumed without creating ACP input.

### Evidence

- Synthetic HTTP and bridge tests passed for idle and queued execution,
  concurrent retries, lost publication, mixed history and stale identity.

### Links

- <https://github.com/sympoies/nils-cli/issues/5019>
