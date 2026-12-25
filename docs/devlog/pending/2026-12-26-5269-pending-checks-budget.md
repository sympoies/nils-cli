## 2026-12-26 - Delivery timeout tests no longer depend on stub start speed
<!-- devlog-id: 2026-12-26-5269-pending-checks-budget -->

### Result

- Two forge-cli delivery integration tests that assert a checks wait times out
  gave that wait a 1s budget. They now give it 20s, so the first poll is
  admitted long before the deadline however slow the stubbed provider calls
  are. Only the test file changes.
- The third 1s use in the file was checked and left alone: it asserts
  checks_not_registered on an empty-checks fixture, which is the outcome a fast
  and a slow host both produce, so it does not depend on stub speed.

### Why / context

- On a loaded self-hosted macOS runner the stubbed provider calls did not
  finish inside 1s, so no check was ever read. The poll loop classifies an
  expiry with no admitted check as checks_not_registered rather than
  checks_timeout, and the test failed on the exit code. The failure removed an
  unrelated pull request from the merge queue.
- The wait budget is the only knob a test has here: the deadline starts inside
  the poll, so a first poll that outlives it is indistinguishable from a head
  nothing ever registered. Raising the budget is the smallest change that keeps
  the outcome under test - pending checks still never become terminal.

### Evidence

- Delaying every stubbed provider call by 2s reproduced the recorded failure
  exactly: exit 65, checks_not_registered, visible_count 0, duration_ms 1002.
  The same delay against the 20s budget passes, and so does every call delayed
  5s.
- Both named regressions still fail the test: treating an expired wait as
  success lets the delivery reach the merge step, and reporting the expiry as
  checks_not_registered after a pending check was read changes the exit code to
  65.
- 20 consecutive runs with retries disabled passed on a busy macOS host at a
  1-minute load average between 6.8 and 27.8, 21.6s to 24.7s each.

### Links

- Tracking issue: <https://github.com/sympoies/nils-cli/issues/5269>
