## 2027-01-01 - agent-session: skip broker default and refuse explicit account for inapplicable Codex providers on serve create
<!-- devlog-id: 2027-01-01-codex-custom-provider-create-5655 -->

### Result

- Added provider_facts::codex_account_applicable reusing derive() so serve
  create and codex_account::view_for_record share one parser.
- Updated serve/create.rs to skip resolve_initial_codex_account when Codex
  accounts are inapplicable (e.g. requires_openai_auth=false or --oss),
  returning 200 OK and submitting the initial prompt once.
- Refused explicit account or codex_account with an inapplicable Codex provider
  before launch with HTTP 400 codex-account-provider-conflict and no session,
  tmux, or broker side effects.
- Verified resume_start::resolve_codex_account does not select a broker default
  and already refuses inapplicable agent_args with resume-unsupported via
  start_resume::codex::admit.

### Why / context

- Creating a Codex session through serve with a custom provider that does not
  use OpenAI auth selected the broker current_default, deferred the prompt, and
  then failed with 502 codex-account-binding-failed while leaving the session
  running without its prompt (Refs #5655).

### Evidence

- Pre-fix red recorded via test-first-evidence on
  codex_custom_provider_create_skips_broker_default_and_submits_prompt_once
  (502 codex-account-binding-failed vs 200 OK).
- Post-fix focused nextest suite: 12 passed, 0 failed across
  codex_custom_provider, provider_facts, and
  default_codex_launch_resolves_and_records_the_current_account.
- bash scripts/ci/file-size-audit.sh --strict passed with 0 regressions.

### Links

- Refs #5655
