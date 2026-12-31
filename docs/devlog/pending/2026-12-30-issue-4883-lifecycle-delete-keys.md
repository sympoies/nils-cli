## 2026-12-30 - Prepare lifecycle authority evidence and delete request keys
<!-- devlog-id: 2026-12-30-issue-4883-lifecycle-delete-keys -->

### Result

- The writer distinguishes missing generation evidence from malformed
  responses. Start and Transfer accept registry issue references. CLI and HTTP
  delete validate optional operation keys without enabling enforcement.

### Why / context

- A caller must be able to name the same close operation across transports,
  while a missing generation can never authorize an effect.

### Evidence

- Five focused assertions failed before implementation, including an HTTP
  delete that ignored an explicit null key and a typed missing generation
  rejected as a schema error.

### Links

- <https://github.com/sympoies/nils-cli/issues/4883>
