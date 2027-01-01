## 2027-01-02 - Inspect GitHub rulesets through the selected identity
<!-- devlog-id: 2027-01-02-inspect-github-rulesets-through-the-selected-identity-18f6c609db9ec268-345a39 -->

### Result

- List inherited and repository rulesets and return an ID-bound digest on get.

### Why / context

- Missing bypass data and inaccessible resources must remain distinguishable
  from empty policy.

### Evidence

- Hermetic repo_protection CLI fixtures exercise provider requests and refusal
  paths.

### Links

- Refs #2940
