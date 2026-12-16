## 2026-12-16 - Report one agy usage entry per saved profile
<!-- devlog-id: 2026-12-16-issue-4823-agy-usage-profiles -->

### Result

- agy-cli gains diag rate-limits --all, which reads usage for every saved
  profile and the live login without writing any login.
- GET /usage/v1?providers=agy returns one entry per profile: account is the
  nickname auth use accepts, and an optional boolean current marks the profile
  auth current reports. An unmatched live login stays as active (or
  active-login); with no profiles the output is unchanged.

### Why / context

- The agent-session reader reported a single placeholder agy entry, so an
  account selector could not list agy accounts.
- A profile that is not live is read from a private temporary HOME inside the
  secret directory that holds a copy of its login and is removed on return.
  Results carry fixed messages only: no token, email or path.

### Evidence

- Before the reader change, 7 of the 10 agy cases in tests/serve_usage_v1.rs
  failed against the new collection fixtures (including the three new
  multi-profile, unmatched-login and one-failing cases); they pass after it.
- Focused: cargo nextest run -p nils-agy-cli -p nils-agent-session agy usage_v1
  current_is, 135 passed, including 5 agy-cli diag tests and the secret-leak
  tests for the fixtures and responses.
- The local-fast check: fmt, clippy -D warnings, file-size, docs, completion
  and devlog audits passed. Its workspace test stage stopped on two nils-common
  forge_identity_https tests that need a host Git credential-helper setup this
  host lacks (crate unchanged). A separate nils-agent-session run showed
  load-related failures that pass when rerun alone; none touch usage or
  agy-cli.
- Live check with two real agy profiles is not done here; it needs a host with
  two saved profiles and is left to the resident tester.

### Links

- <https://github.com/sympoies/nils-cli/issues/4823>
