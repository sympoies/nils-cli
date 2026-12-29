## 2026-12-28 - Skip the agent-session tempdir probe for workspace version bumps
<!-- devlog-id: 2026-12-28-issue-5415-probe-version-bump -->

### Result

- The existing check explains version-only skips and runs on mixed or
  unreadable inputs.

### Why / context

- A release bump cannot introduce a new tempdir race.

### Evidence

- All 26 delivery workflow tests passed. The detector skipped the release diff
  from #5414.

### Links

- <https://github.com/sympoies/nils-cli/issues/5415>
