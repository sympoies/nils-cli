## 2027-01-02 - Retire the session provider and guard unsupported records
<!-- devlog-id: 2027-01-02-retire-the-session-provider-and-guard-unsupported-records-18f6bbc8377402f3-28fa0c -->

### Result

- Session listings preserve unknown agent names. Launch refuses unsupported
  records before mutation. Deletion and maintenance require a recognized
  runtime after loading resume metadata.

### Why / context

- An absent tmux pane cannot establish that an unknown runtime stopped.
  Supported sessions and stored conversations must remain intact.

### Evidence

- The mixed-store CLI regression verified read-only refusal, journal retention,
  sidecar runtime checks and identity-fenced deletion.

### Links

- <https://github.com/sympoies/nils-cli/issues/3857>
