## 2026-12-27 - Keep the signing fixture keyring on a short path
<!-- devlog-id: 2026-12-27-issue-5001-signing-fixture-socket -->

### Result

- The `worktree::backup_signing` fixture of git-cli keeps its keyring in a
  short directory from `nils_test_support::short_socket_path`, so its agent
  starts for any temp root length.

### Why / context

- gpg-agent binds its sockets inside the keyring. Under the temp directory
  probe that path passed the Unix socket limit. `gpgconf --create-socketdir`
  needs a `/run/user` directory, which macOS does not have.
- The short directory is outside the probe's view, so a guard around the
  keyring stops the agent and removes the directory, also when the fixture
  setup fails.

### Evidence

- On macOS both affected tests failed under the probe before the change and
  passed after it. All five tests passed with the normal temp root, and no
  agent or keyring was left, also after a forced setup failure.

### Links

- <https://github.com/sympoies/nils-cli/issues/5001>
