## 2027-01-02 - Verify GitHub branch protection updates by node ID
<!-- devlog-id: 2027-01-02-verify-github-branch-protection-updates-by-node-id-18f6c92f0f9dbea1-2a3b5 -->

### Result

- Keep the branch pattern fixed and verify every field after a single mutation.

### Why / context

- Using the existing rule ID preserves wildcard selection. Actor lists and
  required check app IDs must survive replacement.

### Evidence

- Hermetic repo_protection tests verify CLI envelopes and provider request
  logs.

### Links

- Refs #2940
