## 2026-12-17 - Report worktree-owned target rewrites per gate step instead of refusing
<!-- devlog-id: 2026-12-17-target-guard-ownership-4354 -->

### Result

- target_guard.py verify accepts --step and --worktree-build-dir: when the
  target directory equals the worktree-recorded build directory, rewrites are
  reported as a warning naming each path and the gate step, the baseline is
  refreshed, and the run continues; shared targets keep the refusal.
- local-fast verifies after each test step in workspace and package modes,
  attributing any rewrite to the step whose window it appeared in, and resolves
  ownership with git-cli worktree go --build.

### Why / context

- On a busy host, local-fast failed with "shared target replaced" even when
  CARGO_TARGET_DIR was allocated to one managed worktree alone (#4354): a git
  operation in another worktree (fetch, tag, pack-refs) changed the shared git
  state that nils-build-info watches; the next cargo step of the gate re-ran
  its build script and relinked the executables the guard had snapshotted,
  which the guard misattributed to another lane.

### Evidence

- Unit and gate-integration suites cover the owned warning, baseline refresh,
  step attribution, mismatch refusal, and shared refusal; a fixture whose build
  script rerun relinked snapshotted executables mid-gate reproduced the report
  end to end.

### Links

- <https://github.com/sympoies/nils-cli/issues/4354>
