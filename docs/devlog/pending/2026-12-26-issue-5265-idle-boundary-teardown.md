## 2026-12-26 - The idle-boundary fixtures wait for their observation batch
<!-- devlog-id: 2026-12-26-issue-5265-idle-boundary-teardown -->

### Result

- Every test in the idle_boundary group now waits for its detached
  list-observation batch before the fixture directory is dropped. One shared
  helper does the wait with a bounded deadline, and the loop pace.rs had
  inlined uses it too. Only test code changes.
- A new test asserts the invariant directly instead of racing the filesystem:
  no observation batch is running when the fixture directory is dropped. It
  parks the provider read with an explicit gate and waits for the batch to reach
  it, so the window is not a transport delay that a loaded host can outrun.

### Why / context

- A list request answers before its observation batch finishes, and
  ListObserver::schedule discards the JoinHandle, so a test can return while
  the batch can still write into its fixture. A write that lands after
  remove_dir_all listed the root but before the final rmdir fails that removal
  with ENOTEMPTY, and TempDir::drop ignores removal errors, so the run leaves
  the directory behind and the temp-dir probe fails a run in which every test
  passed.
- The leak never reproduced locally, so the fix asserts what the temp-directory
  policy already requires: stop background work before the fixture drops, and
  wait on the last write rather than the first observable one.

### Evidence

- Red before the fix on the baseline commit: assertion failed:
  !observer.is_running(), exit 100.
- 33 of 33 tests in the group pass after the fix.
- 30 consecutive scripts/ci/tempdir-leak-probe.sh runs over the group left
  nothing behind on a 32-core Linux host at a load average between 22 and 55.
- The 100-repeat macOS run the issue asks for is still outstanding.

### Links

- <https://github.com/sympoies/nils-cli/issues/5265>
- <https://github.com/sympoies/nils-cli/actions/runs/51797262231/job/160132152129>
