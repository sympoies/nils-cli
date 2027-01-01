## 2027-01-01 - agent-session: skip broker default and refuse explicit account for inapplicable Codex providers on serve create
<!-- devlog-id: 2027-01-01-codex-custom-provider-create-5655 -->

### Result

- Fresh Codex creates skip the broker default and submit the prompt once for
  `--oss`, `ollama`, `lmstudio`, `amazon-bedrock`, `amazon-bedrock-runtime`, `gcp`
  and custom providers defined in launch arguments with `requires_openai_auth`
  omitted or false. An explicit `account` or
  `codex_account` returns HTTP 400 `codex-account-provider-conflict` before
  launch, session creation or broker access.
- The same rule marks account views inapplicable and refuses incompatible
  resume arguments with `resume-unsupported` when the source binding is known.

### Why / context

- Selecting a broker account that the provider cannot use left a running
  session without its initial prompt after HTTP 502 `codex-account-binding-failed`.
- Codex treats non-TOML override values as strings, so unquoted names and
  URLs also define a provider. Custom definitions default to false for auth. A provider
  name alone may refer to an unseen definition in `config.toml`, so it keeps
  the normal binding path. The reserved `openai` provider ignores a false override.

### Evidence

- Before the second repair, all four new create cases reported applicable
  accounts and accepted explicit accounts. Resume accepted the unquoted definition.
- Fixture tests cover direct prompt delivery, refusal before launch, default
  binding before the prompt and read-only resume preflight.

### Links

- Refs #5655
