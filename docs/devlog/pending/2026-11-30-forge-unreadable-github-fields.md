## 2026-11-30 - Fail with a typed permission error on unreadable GitHub fields
<!-- devlog-id: 2026-11-30-forge-unreadable-github-fields -->

### Result

- forge-cli pr view, pr checks and pr wait-checks (including the required-set
  gate) fail with github_permission_denied (DATA 65) when the credential cannot
  read a field the result depends on, naming the field and the contents: read
  permission; pr checks no longer reports a pending required check it invented
  from an unreadable rollup.

### Why / context

- A read-only GitHub App without contents: read on a private repository got a
  false pending (wait-checks would wait to its deadline) or a generic
  backend_error.

### Evidence

- Fake-provider tests: denied merge commit, rollup, branch protection and
  ruleset reads give the typed error; readable fields keep their results; red
  on the previous head.

### Links

- <https://github.com/sympoies/nils-cli/issues/4260>
