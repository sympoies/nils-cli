## 2027-01-01 - Verify relay requests for handover evidence
<!-- devlog-id: 2027-01-01-handover-participant-routes -->

### Result

- Added private participant routes for relay evidence and decisions. The released daemon still registers no managed handover route.
- Separated consumed nonces and rotating refusal logs from retained participant decisions and settlement evidence.
- Reserved one decision per effect and kept previews and refusals before binding out of the retained document count.
- Kept up to 16 repeat scan results with the original result so a later empty scan can prove completion.

### Why / context

- Only the configured relay can coordinate the pair. Each request needs a fresh binding and the origin must still prove the caller before preparation.
- The same failure code can precede publication or follow index replacement. Only the latter needs durable readback for this attempt.

### Evidence

- Loopback tests exercise both endpoint hosts and a third caller host, refusal without a relay, replay, revocation, disclosure and size limits.
- Tests cover the last decision, 256 documents, admission refusals, interrupted publication and scan history across restart.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
- <https://github.com/sympoies/nils-cli/pull/5719>
