## 2026-12-25 - Managed session TMPDIR is a real short path
<!-- devlog-id: 2026-12-25-issue-4292-session-tmpdir-real-path -->

### Result

- Managed sessions get the resolved AGENT_HOME/tmp/<eight characters> directory
  as TMPDIR. The per-session /tmp/ark-<token>/t symlink and its token marker
  are gone.

### Why / context

- Tools that reject symlink ancestors, and tools that compare literal with
  resolved paths, failed under the symlink; resolving it gave a path too long
  for Unix sockets. Shortening the directory name solves both and leaves
  nothing to reclaim under /tmp. The sweep now identifies a directory by its
  owner file, so directories created under the earlier naming are reclaimed by
  the same rule.

### Evidence

- The new unit test failed on the symlink before the change. The agent-session
  suite covers launch, resume, name collision, sweep and mount retention.

### Links

- <https://github.com/sympoies/nils-cli/issues/4292>
