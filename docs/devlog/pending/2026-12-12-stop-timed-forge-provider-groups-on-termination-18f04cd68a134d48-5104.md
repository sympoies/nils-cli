## 2026-12-12 - Stop timed forge provider groups on termination
<!-- devlog-id: 2026-12-12-stop-timed-forge-provider-groups-on-termination-18f04cd68a134d48-5104 -->

### Result

- Termination signals kill registered timed provider and probe process groups
  before preserving the original signal exit.

### Why / context

- Timed children run in separate process groups and otherwise survive
  termination of the CLI.

### Evidence

- Signal regression tests reproduce continued calls before the fix and pass
  after it; deadline regressions pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4569>
