## 2026-12-31 - Keep pending prompt markers when boot recovery cannot read them
<!-- devlog-id: 2026-12-31-prompt-marker-read-failure -->

### Result

- Boot recovery removes a waiting marker only after reading a token from
  another boot. A live owner can still clear its marker before delivery.

### Why / context

- Atomic publication protects token contents. A sweep can still lose the path
  between listing and opening it, then remove a replacement. A transient read
  error alone also caused a false refusal.

### Evidence

- On unmodified main, delaying unlink reproduced the false abandonment in five
  of five runs. Injecting an I/O error while opening a live marker reproduced
  it without replacement.

### Links

- <https://github.com/sympoies/nils-cli/issues/4793>
