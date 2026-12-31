## 2026-12-31 - Give the isolation guard room above its current duration
<!-- devlog-id: 2026-12-31-isolation-guard-limit -->

### Result

- The full validation isolation guard has a 40-minute limit instead of 25.

### Why / context

- The guard grew from 15 minutes on 2026-12-19 to about 25. In run
  52888119587 it printed `env-guard: ok` 0.04 seconds before the job was
  cancelled at the old limit. A cancelled guard fails the full validation gate
  and turns off the automatic macOS retry.
- Most of the growth is in the `nils-agent-session` lib and integration tests.
  Making those faster is separate work.

### Evidence

- Job logs of runs 50478622301, 52754841267 and 52888119587 give the durations.
- The first nightly or manual run after merge has to finish the guard with
  `success`.

### Links

- <https://github.com/sympoies/nils-cli/issues/5612>
