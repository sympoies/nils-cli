## 2026-11-30 - Forge identity policy tolerates unknown credential kinds
<!-- devlog-id: 2026-11-30-issue-4261-credential-kind-forward-compat -->

### Result

- A forge identity policy credential of an unknown `kind` now parses and is
  refused only when selected, with `identity_credential_kind_unsupported`
  naming the credential and kind. `identity_policy_invalid` from a parse
  failure now names the failing table/key and a reason, never a value.


### Why / context

- A policy gaining a new credential kind made every older binary on a host
  refuse all identity operations with a bare error, even for principals that
  never use it. Unknown keys inside known tables still refuse.


### Evidence

- Tests red on origin/main (whole policy invalid, bare error), green after;
  focused nils-common identity tests and nils-cli-checks-entrypoint
  --local-fast.

### Links

- <https://github.com/sympoies/nils-cli/issues/4261>
