## 2026-12-11 - serve resume tmux fixture consumes the provider transport
<!-- devlog-id: 2026-12-11-issue-4613-serve-resume-provider-keys -->

### Result

- The fixture_tmux script behind resume_tmux and live_resume_tmux now reads and
  unlinks the AGENT_SESSION_PRIVATE_PROVIDER_ENV transport on new-session, like
  the held launch wrapper, so the serve resume composition tests complete the
  consume handshake whether or not the ambient environment carries the Claude
  provider keys. A new regression test drives the console resume composition
  under a deterministic provider-key set (two keys set explicitly, the
  remaining provider keys removed, so the result never depends on the caller's
  environment; the allowlisted official endpoint keeps account eligibility
  unchanged).

### Why / context

- #4603/#4608 fixed the restart_fixture family, but the serve resume
  composition tests use a different tmux fixture. With any of the four provider
  keys present, claude_environment::prepare writes the transport file and
  output waits for the launch wrapper to read and unlink it; the fixture never
  read it, so resumes failed with command-timeout 'provider environment was not
  consumed' after the 10s consume timeout. CI carries none of the keys, so the
  failure only reproduced in local shells.

### Evidence

- The two issue-named composition tests plus the new regression test: 0/3 pass
  before the fix (command-timeout, provider environment was not consumed,
  ~10.7s each, exit 100); 3/3 pass after the fix with the four keys set and
  with all four unset.
- The regression test was then revised to the spec card's deterministic key
  set (ANTHROPIC_BASE_URL on the allowlisted official endpoint and
  CLAUDE_CODE_MAX_CONTEXT_TOKENS set; ANTHROPIC_API_KEY and
  ANTHROPIC_AUTH_TOKEN removed). Its red was re-recorded with the fixture
  reverted (10.8s, exit 100, the same consume-timeout error); the revised
  trio passes 3/3 with the keys set and stripped, and a broad focused run of
  the fixture callers (serve resume_tests plus serve account_switch, 41
  tests) passes 41/41 with the keys stripped.
- The full local-fast gate passed in a CI-equivalent clean environment
  (3941/3941 package tests, doc-tests and all audits); under ambient
  provider keys the same suite passes the issue-named tests and the new
  regression test in-run and fail-fasts only at a pre-existing
  out-of-scope ambient-key-sensitive test (`claude_live_tmux` in the
  size-baselined `serve/tests.rs`, untouched by this change).

### Links

- <https://github.com/sympoies/nils-cli/issues/4613>
