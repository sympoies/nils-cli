## 2026-12-21 - Read a heartbeat replaced by rename after open
<!-- devlog-id: 2026-12-21-issue-2517-heartbeat-rename-reader -->

### Result

- Broker heartbeat checks no longer report a fresh heartbeat as stale when its
  writer republishes it by atomic rename during the read.
- This removes the cause of the federation acceptance test's intermittent
  `coordination-broker-lost` (heartbeat is stale) failures. The broker was
  ready and its capability present in those runs; only the heartbeat read
  failed.

### Why / context

- The shared private-file reader opens the heartbeat and then refuses any inode
  whose link count is not 1. A rename that lands between the open and the
  metadata check leaves the opened inode with no link, so a heartbeat published
  one second earlier read as untrusted and the broker looked lost.
- The production heartbeat sidecar and the fixture both publish by atomic
  rename, so any broker authentication could hit the window; busy hosts widen
  it. Only an extra hard link (link count above 1) still makes the input
  untrusted.

### Evidence

- A reader-versus-rename-writer unit test reported 1161 of 20000 reads stale
  before the change and none after; a hard-linked heartbeat is still refused.
- An end-to-end CLI probe against a synthetic root with a continuously renamed
  heartbeat returned heartbeat-stale or unauthorized refusals on 39 of 400
  calls with the pre-change binary and none with the fixed one. CPU starvation
  alone did not reproduce the failure.

### Links

- <https://github.com/sympoies/nils-cli/issues/2517>

### Follow-ups

- Earlier lock-timeout, connection-refused, missing-audit-row and
  remote-messaging-unavailable occurrences on #2517 are separate observations
  and are not attributed to this cause.
