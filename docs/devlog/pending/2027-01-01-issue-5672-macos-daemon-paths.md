## 2027-01-01 - Avoid probing /home/linuxbrew/.linuxbrew on macOS in DaemonPaths::for_session
<!-- devlog-id: 2027-01-01-issue-5672-macos-daemon-paths -->

### Result

- Parameterized shared-daemon install root selection by target OS in
  DaemonPaths::for_session so macOS omits /home/linuxbrew/.linuxbrew while
  Linux retains it, and added cross-platform unit tests covering both OS root
  lists.

### Why / context

- On macOS, /home is managed by the automounter; canonicalizing a Linux-only
  path below /home during session close or delete can trigger automounter
  lookups that are never valid install roots on macOS.

### Evidence

- Pre-fix red recorded via test-first-evidence on
  macos_for_session_does_not_probe_below_home; post-fix cargo nextest run -p
  nils-agent-session --lib delete_recovery passed 49/49 tests; bash
  scripts/ci/file-size-audit.sh --strict passed with 0 regressions.

### Links

- <https://github.com/sympoies/nils-cli/issues/5672>
