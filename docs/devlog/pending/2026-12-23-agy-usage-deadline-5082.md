## 2026-12-23 - Give agy usage reads 20 seconds
<!-- devlog-id: 2026-12-23-agy-usage-deadline-5082 -->

### Result

- agy-cli gives the usage reads of one command 20 seconds in total instead of 3
  seconds each. Reads of several profiles share that limit. Other agy calls keep
  3 seconds, and a read over the limit is still `upstream-timeout`.

### Why / context

- On a busy host a usage read takes 3 to 4 seconds, so the old limit failed reads
  that were about to finish.
- The limit is shared because more than 16 profiles are read in turns, and
  agent-session stops waiting for the command after 30 seconds.

### Evidence

- The two tests with a provider that answers after 5 seconds failed before the
  change and pass after it.
- On a 16-core Linux host at a load of 52 to 61, ten live
  `diag rate-limits --all` reads with one login succeeded in 2.8 to 4.0 seconds;
  six took 3.2 seconds or more. Release 1.47.15 failed 4 of 10 reads at a load of
  48 to 63.

### Links

- <https://github.com/sympoies/nils-cli/issues/5082>
