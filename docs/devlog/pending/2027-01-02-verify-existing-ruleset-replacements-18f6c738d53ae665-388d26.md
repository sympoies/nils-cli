## 2027-01-02 - Verify existing ruleset replacements
<!-- devlog-id: 2027-01-02-verify-existing-ruleset-replacements-18f6c738d53ae665-388d26 -->

### Result

- Preview full ruleset changes and check every sent field after one write.

### Why / context

- Bypass visibility varies by caller. Exclude caller metadata from the digest
  and reject hidden policy.

### Evidence

- Hermetic repo_protection tests verify CLI envelopes and provider request
  logs.

### Links

- Refs #2940
