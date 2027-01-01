## 2027-01-01 - agent-session: skip broker default and refuse explicit account for inapplicable Codex providers on serve create
<!-- devlog-id: 2027-01-01-codex-custom-provider-create-5655 -->

### Result

- Fresh Codex creates skip the broker default and submit the prompt once for
  `--oss`, `ollama`, `lmstudio` and custom providers defined in launch arguments
  with `requires_openai_auth` omitted or false. An explicit `account` or
  `codex_account` returns HTTP 400 `codex-account-provider-conflict` before
  launch, session creation or broker access.
- The same rule marks account views inapplicable and refuses incompatible
  resume arguments with `resume-unsupported` when the source binding is known.

### Why / context

- Selecting a broker account that the provider cannot use left a running
  session without its initial prompt after HTTP 502 `codex-account-binding-failed`.
- Codex defaults the auth flag to false for custom definitions. A provider
  name alone may refer to an unseen definition in `config.toml`, so it keeps
  the normal binding path. The reserved `openai` provider ignores a false override.

### Evidence

- Before the repair, the three newly covered providers reported applicable
  accounts and accepted explicit accounts. The reserved provider skipped binding.
- All 19 focused tests passed after the repair, including fixture creates,
  provider facts, default binding and read-only resume preflight.

### Links

- Refs #5655
