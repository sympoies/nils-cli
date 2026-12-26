## 2026-12-25 - Refuse expired crew lists and unlisted purposes
<!-- devlog-id: 2026-12-25-issue-5155-crew-list-guards -->

### Result

- remote-cli refuses a crew host list whose schema_version is not
  crew.ssh-hosts.v1 (crew-schema-unsupported) or whose expires_at is in the
  past, missing or unreadable (crew-list-expired). The expiry refusal names the
  expiry time and says the crew inventory refresh is overdue.
- exec --via crew requires the exec purpose and shell --via crew requires the
  shell purpose on the matched host entry (crew-purpose-not-listed); one
  purpose does not imply the other and a jump host is never consulted. crew
  resolve applies only the schema and expiry checks.
- The crew-host-key-mismatch message now names both the key type and the
  fingerprint; its code and exit status are unchanged.

### Why / context

- The service leaves schema_version, expires_at and purposes to the client, and
  the wrapper read none of them: it used expired lists, ran commands or opened
  shells on hosts listed only for transfer, and accepted any version whose
  fields happened to parse.

### Evidence

- Seven new refusal tests failed against the unmodified code before the change
  (test-first evidence record retained); afterwards the full remote-cli suite
  passes on fixtures moved to unexpired contract-shaped lists. No live crew
  service was contacted.

### Links

- <https://github.com/sympoies/nils-cli/issues/5155>
