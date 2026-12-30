## 2026-12-30 - agent-session: advertise agy_create_account on the session list
<!-- devlog-id: 2026-12-30-5456-agy-create-account -->

### Result

- GET /sessions now reports capabilities.agy_create_account, true only while
  agy_create is true and AGENT_SESSION_AGY_ACCOUNT_ROOT is an absolute path.
- The capability and the agy create path share one root check
  (configured_root); the capability reads only the environment, never login
  files or nickname lists.

### Why / context

- Consumers could not detect that a fresh agy create accepts account; they had
  to guess from the agent-session version.

### Evidence

- Focused session-list tests cover root set, root unset, relative root, and
  create refused; agy account unit tests unchanged and green.

### Links

- Refs #5456
