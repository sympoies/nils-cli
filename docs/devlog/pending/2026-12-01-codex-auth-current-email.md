## 2026-12-01 - Report the matched Codex login email
<!-- devlog-id: 2026-12-01-codex-auth-current-email -->

### Result

- The auth current JSON result includes the matched stored login email when
  available.

### Why / context

- Consumers can identify the account associated with a stored login without
  exposing tokens.

### Evidence

- CLI JSON acceptance tests cover present and absent email claims and token
  redaction.

### Links

- <https://github.com/sympoies/nils-cli/issues/4336>
