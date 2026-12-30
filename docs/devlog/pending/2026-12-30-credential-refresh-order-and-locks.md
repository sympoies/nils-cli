## 2026-12-30 - Protect stored refresh tokens when sync cannot establish an order
<!-- devlog-id: 2026-12-30-credential-refresh-order-and-locks -->

### Result

- Auth sync keeps the stored credential and timestamp on ambiguous refresh
  order. Shared credential locks support a configurable directory and ordered
  acquisition.

### Why / context

- Whole-second timestamps can tie after different token rotations. A missing or
  invalid time also gives no basis for choosing between tokens.

### Evidence

- The pre-fix persistence test failed for eight timestamp pairs. The CLI
  contract test verified the refusal reason, explicit replacement guidance and
  preservation of a shared timestamp.

### Links

- <https://github.com/sympoies/nils-cli/issues/4636>
