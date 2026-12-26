## 2026-12-26 - Start the fake tmux of the glance tests before they measure it
<!-- devlog-id: 2026-12-26-issue-4949-start-glance-tmux -->

### Result

- The two overlapping-glance tests start their fake tmux script once before the
  captures that they measure. The capture limit, the retries and the assertions
  are unchanged.

### Why / context

- The first start of a new script can be much slower than later ones. On a
  macOS host it took about 220 ms, later starts 7 ms. The script also sleeps
  for 0.55 s so that the two captures overlap. Together that leaves little of
  the one-second capture limit.

### Evidence

- With a temporary delay of 0.5 s in only the first start, both tests fail
  without the change with the error seen in two merge queue jobs. With the
  change they pass with 0.5 s and with 1.1 s. That the start was slow in those
  jobs is a match in time, not a trace.

### Links

- <https://github.com/sympoies/nils-cli/issues/4949>
