## 2027-01-02 - Protect the active Codex login during remote imports
<!-- devlog-id: 2027-01-02-codex-remote-login-protection -->

### Result

- Remote imports archive an unsaved login under the credential locks. A
  protection failure stops execution. Missing refresh times stay unknown.

### Why / context

- An access-only payload can replace the only refresh token. Treating import
  time as refresh time also distorts later comparisons.

### Evidence

- Synthetic pull, configured refresh, automatic refresh and pre-exec tests
  reproduced the loss. Stub commands verify recovery, refusal and transport
  fallback.

### Links

- Refs #4638
