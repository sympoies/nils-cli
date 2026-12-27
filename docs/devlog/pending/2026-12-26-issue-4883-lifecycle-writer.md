## 2026-12-26 - Fence session writer attempts independently of transport
<!-- devlog-id: 2026-12-26-issue-4883-lifecycle-writer -->

### Result

- Added an internal lifecycle writer for native observations, managed authority
  checks and durable operation recovery. Production entrypoints remain
  unchanged pending coordinated activation.

### Why / context

- The diagnostic journal cannot prove that an interrupted effect is safe to
  repeat. Recording the attempted step before execution and requiring
  identity-bound readback keeps retries from repeating uncertain work. Only
  fresh authority answers can satisfy external duties.

### Evidence

- An isolated lost-reply regression reproduced two effects for one request
  before the writer was introduced. The process probe verified a JSON batch
  round trip through stdin and stdout.

### Links

- <https://github.com/sympoies/nils-cli/issues/4883>
