## 2026-12-27 - Notice a repointed start link on Linux
<!-- devlog-id: 2026-12-27-issue-5171-serve-linux-start-link -->

### Result

- A scoped `agent-session serve` on Linux exits 75 when the link it was started
  through moves to another release while the old one stays installed. This
  works for a start by absolute path, by relative path and by bare name through
  `PATH`.
- A start name that does not lead to the running executable is ignored. Serve
  then watches its own file, as before.

### Why / context

- Linux reports the resolved file as the current executable, so the link was
  never recorded. macOS reports the start path and was not affected.
- The start path comes from `argv[0]`, with the same lookup that launch
  wrappers already use.

### Evidence

- On Linux, the three new start-link tests failed before the fix. The other six
  tests in the file passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/5171>
