## 2026-12-28 - Attribute serve lifecycle requests
<!-- devlog-id: 2026-12-28-attribute-serve-lifecycle-requests-18f571eeae38f280-12294 -->

### Result

- Lifecycle journal rows identify machine-operator requests, forwarded edge and
  end principals, and unauthenticated refusals.

### Why / context

- Archive removes the session record, so incident review needs the caller and
  outcome together in the surviving journal.

### Evidence

- Archive router tests exercise success, incarnation conflict, bearer refusal
  and filtering of sensitive or ambiguous labels.

### Links

- <https://github.com/sympoies/nils-cli/issues/5212>
