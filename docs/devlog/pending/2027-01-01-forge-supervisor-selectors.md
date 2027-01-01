## 2027-01-01 - Keep valid review handoff supervisors beside malformed entries
<!-- devlog-id: 2027-01-01-forge-supervisor-selectors -->

### Result

- Valid entries in existing supervisor lists now take effect even beside a
  malformed entry. Recovery still checks the provider base and rejects an
  invalid stale_after.

### Why / context

- Discarding the entire list hid typos behind a missing-policy refusal. Offline
  forge-cli config check now reports every parser warning and fails on invalid
  values without printing selectors.

### Evidence

- The mixed-list regression reproduced the loss of two valid entries. Temporary
  repository tests cover exact recovery, invalid lists, layer isolation and
  redacted text and JSON diagnostics.

### Links

- <https://github.com/sympoies/nils-cli/issues/5393>
