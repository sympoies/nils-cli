## 2026-12-26 - agy start waits for a slow session/new instead of failing it
<!-- devlog-id: 2026-12-26-agy-start-waits-for-a-slow-session-new-instead-of-failing-it-18f4ce917b9c02ba-3f8912 -->

### Result

- The ACP exchange that opens an agy conversation now has its own deadline
  instead of borrowing the 5 s reload budget, and the parent start wait is
  derived from it plus the launch allowance.
- Reaching that deadline reports a named timeout with the seconds that elapsed
  and whether the start was creating or resuming the conversation, while a
  provider that exits is still reported as exited.

### Why / context

- A provider that answered the first session/new only after its own network
  fallbacks was reported as an exited provider. That reads as a crash rather
  than a slow answer, and the dispatch had to be repaired by hand.

### Evidence

- The end-to-end test fails on the previous limit with
  agy-acp-provider-unavailable after 5.6 s and starts once the exchange carries
  its own deadline; the deadline itself is covered in process so no test waits
  for the production limit.

### Links

- Refs #5270
