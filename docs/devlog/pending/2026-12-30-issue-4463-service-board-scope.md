## 2026-12-30 - Board readers can run without mailbox rights
<!-- devlog-id: 2026-12-30-issue-4463-service-board-scope -->

### Result

- Service generations can use board-read-only scope with an independent
  federated board grant. Omitted scope grants mailbox access.

### Why / context

- Accepting new replies after a downgrade would promise delivery to an inbox
  the service cannot read. The daemon checks recipient scope after looking up
  committed session replies so retries still return the original receipt.

### Evidence

- The board fixture reproduced the admission refusal before implementation.
  Board and Console tests passed after the change. The loopback mailbox fixture
  also passed with admission changed during remote discovery.

### Links

- <https://github.com/sympoies/nils-cli/issues/4463>
