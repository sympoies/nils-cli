## 2026-12-23 - Continue an agy turn after access-only login renewal
<!-- devlog-id: 2026-12-23-issue-5124-agy-expiry-continuation -->

### Result

- A matched login expiry can reload the same conversation and issue one prompt
  based on recorded history.

### Why / context

- The login can expire after the worker has started a turn. Recovery requires
  renewed credentials and confirmed command exits.

### Evidence

- Modeled ACP baseline assertions reproduced the missing continuation, missing
  reload boundary, and dropped expiry reason with an open tool.

### Links

- <https://github.com/sympoies/nils-cli/issues/5124>

### Follow-ups

- Verify live renewal and foreground command exit evidence after release.
