## 2027-01-01 - the env-isolation guard keeps its runtime directory inside the socket budget
<!-- devlog-id: 2027-01-01-issue-5532-guard-runtime-dir -->

### Result

- scripts/ci/test-env-isolation-guard.sh creates its own runtime directory
  under /tmp when the caller leaves XDG_RUNTIME_DIR unset, resolves the symlink
  in /tmp, keeps it mode 0700, and removes it on success, failure and
  interruption together with the sentinel root.
- The guard installs its cleanup traps before creating any directory and
  records each owned path as soon as mktemp returns it, so a setup failure
  partway through removes every directory the run created and still exits
  non-zero. A caller-supplied XDG_RUNTIME_DIR never reaches the removed path.
- The guard self-test clears the guard-read variables it inherits from its
  caller, including XDG_RUNTIME_DIR and ENV_GUARD_KEEP, so a developer
  environment cannot change what the cases observe.

### Why / context

- The private app-server socket sits at <XDG_RUNTIME_DIR>/agent-session/cx-<16
  hex>.sock, 38 bytes past the runtime directory, against the workspace
  100-byte socket budget. A runtime directory nested under the caller's temp
  path leaves no room for it on a host whose temp path is already long, so both
  codex_account resume_preparation tests failed with
  codex-app-server-socket-path-too-long and the guard failed for reasons
  unrelated to the change under test.
- CI runs the guard on Linux only, where the temp path is short, so the failure
  stayed a macOS-only local-gate problem. A caller-supplied XDG_RUNTIME_DIR is
  still used unchanged and is never removed.

### Evidence

- Guard run for codex_account::restart::tests::resume_preparation_* with
  XDG_RUNTIME_DIR unset: exit 1 with both tests failing before the change, exit
  0 after.
- scripts/ci/tests/test-env-isolation-guard.test.sh covers the directory length
  against the socket budget, its mode, the absent symlink, removal after
  success, failure and interruption, a setup failure that leaves no directory
  behind, and a caller-supplied directory that survives the run. The self-test
  passes with XDG_RUNTIME_DIR unset, with it exported to a private 0700
  directory that outlives the run, and with ENV_GUARD_KEEP=1 exported.

### Links

- <https://github.com/sympoies/nils-cli/issues/5532>
