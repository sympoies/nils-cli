## 2026-12-27 - Limit agent-hook dispatch to Codex, Claude and Hermes
<!-- devlog-id: 2026-12-27-issue-3857-hook-products -->

### Result

- Dispatch, setup, doctor and validation now reject the retired provider. The
  shared policy engine keeps the other providers’ decisions and inventory
  fields.

### Why / context

- The provider used a separate input protocol and native policy groups.
  Removing both from the product and capability types rejects stale rules
  before evaluation. The standalone validation and workspace commands use
  separate request schemas.

### Evidence

- Three CLI contracts failed on the previous binary. The rebuilt binary
  rejected all three product flags with exit 64 and both policy identifiers
  with exit 65. Doctor listed exactly three providers.

### Links

- <https://github.com/sympoies/nils-cli/issues/3857>
