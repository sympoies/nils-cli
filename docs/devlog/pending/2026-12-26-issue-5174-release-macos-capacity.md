## 2026-12-26 - Retry a release build when no hosted Mac takes it
<!-- devlog-id: 2026-12-26-issue-5174-release-macos-capacity -->

### Result

- The release can queue the same Mac target up to three times under one
  50-minute acquisition deadline. Linux and publication each have one path.

### Why / context

- GitHub recorded a start time even for jobs that never acquired a runner. A
  cancelled job needs an empty runner and step history plus the exact hosted
  acquisition failure to qualify.

### Evidence

- The first replay of a capacity miss followed by success stopped after one
  attempt on main. Synthetic job records now exercise recovery, exhaustion,
  failure and the release gate.

### Links

- <https://github.com/sympoies/nils-cli/issues/5174>
