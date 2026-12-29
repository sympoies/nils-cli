## 2026-12-28 - Attribute serve lifecycle requests
<!-- devlog-id: 2026-12-28-attribute-serve-lifecycle-requests-18f571eeae38f280-12294 -->

### Result

- Lifecycle journal rows identify machine-operator requests and forwarded edge
  and end principals. Bearer refusals rotate in one shared journal.
- Serve finishes dispatch and records the result after a client disconnects.

### Why / context

- Archive removes the session record, so incident review needs the caller and
  outcome together in the surviving journal.

### Evidence

- Archive router tests exercise success, incarnation conflict, bearer refusal
  and filtering of sensitive or ambiguous labels. Rotation and unknown-ID tests
  check journal isolation. A TCP disconnect test checks attribution while an
  archive waits on the session record lock.

### Links

- <https://github.com/sympoies/nils-cli/issues/5212>
