## 2026-12-31 - Continue an expired agy turn after the provider exits
<!-- devlog-id: 2026-12-31-agy-expiry-provider-exit -->

### Result

- The bridge can start one replacement provider for the served conversation
  when renewal succeeds after a matched expiry and the front exits during the
  wait or reload.

### Why / context

- A reload needs a live front. A dead front also leaves the state of its worker
  uncertain. The bridge requires a captured process tree and proof of exit,
  then publishes the verified replacement under the session lock before sending
  any ACP request.

### Evidence

- Synthetic exits during the wait and session/close each produced only the
  original prompt before the fix. Both now produce one history-based
  continuation and one command effect.

### Links

- Refs #5124
