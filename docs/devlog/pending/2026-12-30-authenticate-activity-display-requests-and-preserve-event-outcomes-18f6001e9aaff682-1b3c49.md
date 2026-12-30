## 2026-12-30 - Authenticate activity display requests and preserve event outcomes
<!-- devlog-id: 2026-12-30-authenticate-activity-display-requests-and-preserve-event-outcomes-18f6001e9aaff682-1b3c49 -->

### Result

- Linux verifies the event sender, exact input, private reply endpoint and
  kernel arrival time before releasing settings. Other platforms keep a
  separate settings call.

### Why / context

- Descendants can inherit stderr, and a request already queued at the deadline
  can outlive the polling interval. Only a completed event can survive a
  stalled display write.

### Evidence

- Eight synthetic transport tests cover rejection, sender and event mismatch,
  deadline ordering, output confirmation and single delivery.

### Links

- Refs #4472
