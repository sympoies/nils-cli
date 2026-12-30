## 2026-12-30 - Protect stored refresh tokens when sync cannot establish an order
<!-- devlog-id: 2026-12-30-credential-refresh-order-and-locks -->

### Result

- Auth sync keeps the stored credential and timestamp on ambiguous refresh
  order or a changed stored snapshot. Shared credential locks support a
  configurable directory and ordered acquisition. The override requires
  exact directory-entry spelling for existing credentials. An unreadable
  active login counts as one skip because sync cannot establish an identity.

### Why / context

- Whole-second timestamps can tie after different token rotations. A missing or
  invalid time also gives no basis for choosing between tokens. Separate
  reads can mix identities across an active switch or miss a rotation.
  Hashing case aliases separately can bypass a held backup lock.

### Evidence

- The pre-fix persistence test failed for eight timestamp pairs. The CLI
  contract test verified the refusal reason, explicit replacement guidance and
  preservation of a shared timestamp. Synthetic file replacements reproduced
  both sync races. A mixed-case removal deleted a locked backup on a
  case-insensitive Linux FUSE fixture before the spelling check. A synthetic
  login that denied reads reproduced exit 1 in both JSON and text modes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4636>
