## 2026-12-02 - Filter served provider usage
<!-- devlog-id: 2026-12-02-usage-provider-filter -->

### Result

- Usage requests can select provider slots without reading or refreshing
  excluded slots.

### Why / context

- Consumers with an independent fresh provider snapshot can avoid redundant
  provider requests while unfiltered and reset behavior remains unchanged.

### Evidence

- Synthetic provider integration tests cover filtered refreshes and invalid
  queries.

### Links

- <https://github.com/sympoies/nils-cli/issues/4337>
