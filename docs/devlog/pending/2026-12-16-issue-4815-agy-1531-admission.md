## 2026-12-16 - Launch agy by checked behavior, not an exact version
<!-- devlog-id: 2026-12-16-issue-4815-agy-1531-admission -->

### Result

- The restricted agy launch no longer pins a version. It requires a runnable
  executable whose `acp --help` lists `--sandbox`; the credits, settings and
  ACP checks are unchanged.
- The detected version is recorded as `agy_acp_version` and `GET /sessions`
  reports `capabilities.agy_version` and `agy_create_refusal`.
- The session profile id is now `agy-restricted`.

### Why / context

- agy updates itself, so the exact pin blocked agy creation on every update.

### Evidence

- Tests for an unlisted version, a missing flag, the profile and the version
  record failed on main and pass now.

### Links

- <https://github.com/sympoies/nils-cli/issues/4815>
