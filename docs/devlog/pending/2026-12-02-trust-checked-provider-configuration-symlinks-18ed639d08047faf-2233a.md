## 2026-12-02 - Trust checked provider configuration symlinks
<!-- devlog-id: 2026-12-02-trust-checked-provider-configuration-symlinks-18ed639d08047faf-2233a -->

### Result

- Setup and doctor accept trusted symlinked provider configuration and setup
  preserves the link.

### Why / context

- Shared provider settings need the same ownership, permission and size
  boundary across every link and target.

### Evidence

- Synthetic setup, doctor and dispatch regression tests cover the trusted
  layout and unsafe paths.

### Links

- <https://github.com/sympoies/nils-cli/issues/4363>
