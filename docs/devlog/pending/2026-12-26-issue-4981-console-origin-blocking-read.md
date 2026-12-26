## 2026-12-26 - Let the fake relay of the Console origin tests wait for the request
<!-- devlog-id: 2026-12-26-issue-4981-console-origin-blocking-read -->

### Result

- The fake relay of the `console_origin` tests sets each accepted connection
  back to blocking before it reads the request. The five-second read timeout and
  all assertions are unchanged.

### Why / context

- The relay accepts on a non-blocking listener. On macOS the accepted
  connection inherits that mode, so the read timeout has no effect. When the
  request bytes came after the accept, the first read failed with `WouldBlock`.
  Linux does not pass the mode on.

### Evidence

- On macOS, without retries, 9 of 40 rounds of the `console_origin` tests failed
  before the change, each with `WouldBlock` at the first read of the request.
  After the change, 40 of 40 rounds passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4981>
