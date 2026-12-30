## 2026-12-30 - Reclaim expired session temporary directories with symlinks and sockets
<!-- devlog-id: 2026-12-30-issue-5468-session-tmp-leaves -->

### Result

- The session sweep and relaunch now unlink owned child symlinks and Unix
  sockets relative to their open parent. Linked roots and session paths remain
  untrusted.

### Why / context

- Opening every child rejected leftover links and sockets before cleanup could
  run. No-follow metadata checks verify the owner without opening either entry.
  Linux symlinks always report mode 0777.

### Evidence

- Four regressions failed before the fix. All 31 focused session temporary
  directory tests passed on Linux. A syscall trace showed only no-follow
  metadata lookups and unlink for each link and socket. An isolated namespace
  check retained foreign-owned entries and a bind-mounted socket.

### Links

- <https://github.com/sympoies/nils-cli/issues/5468>
