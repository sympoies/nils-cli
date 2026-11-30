## 2026-11-30 - Read a waiting PR's check rows with one provider call per poll
<!-- devlog-id: 2026-11-30-single-call-poll-4213 -->

### Result

- An undecided `pr wait-checks` poll (also the CI wait inside `pr deliver`)
  reads the head metadata, check runs and commit statuses of the same head
  commit with one GraphQL query instead of three REST calls.
- Unchanged: the first poll and every verdict are complete reads over the
  exact-head REST rows; the required-check set comes from the memo and is
  re-read (branch protection and rules) while a required check is missing; idle
  back-off, rate-limit hints and typed permission errors.
- A query that reports more check suites or check runs than it returned adds
  the same pending truncation row as the REST read.

### Why / context

- The remaining acceptance of the request-volume issue was one provider round
  trip per steady-state poll; the earlier change got it from seven calls to
  three.

### Evidence

- Red on the previous code: a fake-provider, fake-clock test (one complete
  read, three undecided polls, one confirming read) counted 23 provider calls
  where 17 are expected, i.e. 3 calls per undecided poll. Green now: 17, with 1
  call per undecided poll and the same complete reads at the start and at the
  verdict.
- Counting gh shim, one forge-cli process per row, gh process starts, previous
  code vs now: green on the first poll 7 vs 7, CI finishing on the 3rd poll 20
  vs 16, 6th poll 29 vs 19, 12th poll 47 vs 25; steady-state poll 3 vs 1.
- Simulated 30-minute wait at the default 20 s interval with the idle schedule
  (19 polls), computed from those per-poll costs: 68 gh starts before, 32 now
  (about 87 vs 51 with the one cached rate-limit probe per poll).
- Not measured against a live provider: the candidate query was verified
  through fixtures and the exact-head parser shared with the REST rows, and a
  complete read still confirms every verdict over REST.
