## 2027-01-02 - Read GitHub branch protection rules by node ID
<!-- devlog-id: 2027-01-02-read-github-branch-protection-rules-by-node-id-18f6c88a1523f174-3f600a -->

### Result

- Preserve wildcard patterns, actor lists and application bindings when
  inspecting a rule.

### Why / context

- A branch name can match more than one pattern. A node ID identifies one
  existing rule.

### Evidence

- Hermetic repo_protection tests verify CLI envelopes and provider request
  logs.

### Links

- Refs #2940
