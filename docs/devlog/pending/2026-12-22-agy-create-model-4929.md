## 2026-12-22 - Verify a model per fresh agy create
<!-- devlog-id: 2026-12-22-agy-create-model-4929 -->

### Result

- HTTP model and CLI --model select one model for a fresh agy session,
  including Console starts with a named account.

### Why / context

- Normalizing into the public launch switch before relay binds replay to the
  selection and preserves the existing listing and ACP echo checks.

### Evidence

- Six regression tests passed after failing on the original model surface. Two
  simultaneous fixture sessions verified distinct home, listing and ACP
  choices.

### Links

- <https://github.com/sympoies/nils-cli/issues/4929>
