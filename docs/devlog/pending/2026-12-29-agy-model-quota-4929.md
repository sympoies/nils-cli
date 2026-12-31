## 2026-12-29 - Select the agy model and check its quota on fresh starts
<!-- devlog-id: 2026-12-29-agy-model-quota-4929 -->

### Result

- Fresh agy creates accept a model with or without an account. Direct and
  Console starts use the same verified model for quota admission and ACP
  startup.

### Why / context

- An exhausted quota group can coexist with capacity for another model.
  Incomplete usage or a missing selected group cannot prove capacity.

### Evidence

- Synthetic CLI, HTTP and Console tests verified model precedence, grouped
  admission, refusal before prompt delivery, and replay. Both completion
  snapshots passed the freshness audit.

### Links

- <https://github.com/sympoies/nils-cli/issues/4929>
