## 2026-12-13 - Resolve user language rules in forge-cli
<!-- devlog-id: 2026-12-13-forge-language-policy -->

### Result

- Added user-only rule selection and local script detection without changing
  provider calls.

### Why / context

- Repository settings must not weaken a user policy.

### Evidence

- Unit tests cover precedence, exclusions, line numbers and Han majority.

### Links

- <https://github.com/sympoies/nils-cli/issues/4628>
