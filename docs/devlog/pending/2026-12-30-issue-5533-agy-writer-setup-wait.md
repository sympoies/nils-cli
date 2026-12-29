## 2026-12-30 - agy writer setup wait gets its own bounded timeout
<!-- devlog-id: 2026-12-30-issue-5533-agy-writer-setup-wait -->

### Result

- The leak-writer setup in
  a_live_provider_writer_is_stopped_before_the_scoped_tempdir_is_removed now
  uses a dedicated 60 s wait instead of the shared 10 s wait_file limit, so
  slow 5,000-file setup on a loaded macOS runner no longer fails before the
  teardown contract is checked.

### Why / context

- The 10 s wait is setup cost, not the contract under test; the shared limit
  stays for all other tests and the 5,000-file race and harness stop are
  unchanged.

### Evidence

- A forced 12 s setup delay failed with 'leak-writer-5000 never appeared' at
  10.4 s before the change and passed in 12.6 s after; disabling the harness
  stop still failed with !leaked; a never-starting writer failed bounded at
  60.5 s with the same clear message. Linux only; macOS proof is the ten
  merge-group runs after merge.

### Links

- <https://github.com/sympoies/nils-cli/issues/5533>
