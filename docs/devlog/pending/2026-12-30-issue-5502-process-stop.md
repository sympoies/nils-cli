## 2026-12-30 - Preserve the process observation after tmux reports absence
<!-- devlog-id: 2026-12-30-issue-5502-process-stop -->

### Result

- Stop verification reports the unknown process boundary when tmux already
  confirmed absence and its final probe timed out. The stop remains unverified.

### Why / context

- The last probe can have only a fraction of its usual time budget. Its timeout
  used to hide the missing cgroup mount provenance that prevented verification.

### Evidence

- The Linux regression reproduced TmuxStatusUnavailable before the fix. All
  eight focused tests passed afterward, including live sessions, surviving
  processes and verified stops.

### Links

- <https://github.com/sympoies/nils-cli/issues/5502>
