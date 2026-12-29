## 2026-12-30 - agy writer setup wait gets its own bounded timeout
<!-- devlog-id: 2026-12-30-issue-5533-agy-writer-setup-wait -->

### Result

- The leak-writer setup in
  a_live_provider_writer_is_stopped_before_the_scoped_tempdir_is_removed now
  uses a dedicated 60 s wait instead of the shared 10 s wait_file limit, so
  slow 5,000-file setup on a loaded macOS runner no longer fails before the
  teardown contract is checked.
- The leak writer is now hard-capped at 20,000 files and exits on the first
  failed write, so a leaked writer cannot exhaust the host filesystem. If the
  writer finishes (cap reached or write failure) before teardown starts, the
  test fails with a clear message instead of passing by accident.

### Why / context

- The 10 s wait is setup cost, not the contract under test; the shared limit
  stays for all other tests and the 5,000-file race and harness stop are
  unchanged. The cap bounds the blast radius of a leaked writer without
  changing the teardown race the test proves.

### Evidence

- A forced 12 s setup delay failed with 'leak-writer-5000 never appeared' at
  10.4 s before the change and passed in 12.6 s after; disabling the harness
  stop still failed with !leaked; a never-starting writer failed bounded at
  60.5 s with the same clear message.
- With the harness stop temporarily disabled, the test still failed with
  'assertion failed: !leaked' after the scoped tempdir drop panicked (exit
  100). With the limit temporarily lowered to 6,000 and nothing stopping the
  writer, a standalone run stopped at exactly 6,000 files with the done
  marker present and no process left. With the limit temporarily set to
  5,000, the guard failed with 'leak writer finished before teardown'. The
  normal test passed 10 consecutive runs (0.36-0.42 s each). Linux only;
  macOS proof is the ten merge-group runs after merge.

### Links

- <https://github.com/sympoies/nils-cli/issues/5533>
