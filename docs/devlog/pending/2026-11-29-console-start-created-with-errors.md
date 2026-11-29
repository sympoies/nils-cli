## 2026-11-29 - Report post-creation Console start failures as created with errors
<!-- devlog-id: 2026-11-29-console-start-created-with-errors -->

### Result

- agent-session start --via-console keeps the session id and reports outcome
  created_with_errors with exit 20 for any failure after the session exists;
  failures before creation are unchanged.
- The operation receipt records the failing code, so reconcile and an exact
  resubmission of the same operation ID return the same session instead of
  creating another.

### Why / context

- A false not-started result after creation led callers to retry and create
  duplicate long-lived sessions.

### Evidence

- Fixture tests cover a refusal after creation, retry with the same operation
  ID, and a refusal before creation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4244>
