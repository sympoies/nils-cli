## 2026-11-30 - Add service-scoped federated board queries
<!-- devlog-id: 2026-11-30-issue-4300-service-board -->

### Result

- Allow mailbox-admitted services to query a read-only federated board with
  machine freshness.

### Why / context

- Services need a durable identity without borrowing a session capability or
  silently receiving a local-only view.

### Evidence

- Service board acceptance tests exercised two daemon snapshots, admission
  refusals, and an unavailable peer through a fixture aggregator.

### Links

- <https://github.com/sympoies/nils-cli/issues/4300>
