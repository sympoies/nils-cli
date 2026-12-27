## 2026-12-27 - Allow a single session replacement at capacity
<!-- devlog-id: 2026-12-27-session-replacement-admission -->

### Result

- CLI, HTTP and both Console starts accept an exact `replaces` ID. One private
  claim records both occupants without changing session documents.

### Why / context

- Counting alone would grant a second exception after an unrelated exit.
  Rechecking both identities under the admission lock also frees a failed or
  cancelled reservation without a timer.

### Evidence

- CLI and HTTP races, daemon restart, both exit orders, interrupted startup, ID
  reuse and Console replay passed with isolated fixtures.

### Links

- <https://github.com/sympoies/nils-cli/issues/5133>
