## 2027-01-01 - Verify relay requests for handover evidence
<!-- devlog-id: 2027-01-01-handover-participant-routes -->

### Result

- Added private participant routes for relay evidence and decisions. The released daemon still registers no managed handover route.
- Separated consumed nonces and rotating refusal logs from retained participant decisions and settlement evidence.

### Why / context

- Only the configured relay can coordinate the pair. Each request needs a fresh binding and the origin must still prove the caller before preparation.

### Evidence

- Loopback tests exercise both endpoint hosts and a third caller host, refusal without a relay, replay, revocation, disclosure and size limits.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
