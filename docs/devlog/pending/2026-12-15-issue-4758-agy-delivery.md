## 2026-12-15 - agy delivery: env channel, scoped approval, .agents admission
<!-- devlog-id: 2026-12-15-issue-4758-agy-delivery -->

### Result

- agy start admits allowlisted non-secret --env (including
  FORGE_IDENTITY_PRINCIPAL) into the provider process.
- The restricted bridge approves execute requests for plain git, forge-cli and
  declared VALIDATION.toml commands, rejects the rest, and audits every
  decision with a command digest.
- Workspaces whose .agents holds only instructions are admitted; hooks, MCP,
  plugins and agents entries stay refused.

### Why / context

- agy authors could not run git or forge-cli, so they could not deliver work
  (#4758).

### Evidence

- Fake stdio provider tests in agy::delivery_tests and agy::approval_tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4758>
