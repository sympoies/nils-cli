# GitHub App permissions for read commands

A field the credential cannot read ("Resource not accessible by integration")
is never turned into a verdict. `pr view`, `pr checks`, `pr wait-checks` and
the `pr merge` gate fail with `error.kind = "github_permission_denied"`
(`DATA 65`, not transient). The message names the field and the missing
permission.

## Required repository permissions

A read-only GitHub App installation needs:

- Pull requests: read
- Checks: read
- Commit statuses: read
- Metadata: read
- Contents: read, on private repositories

`contents: read` covers the merge commit, the status-check rollup and the
branch protection and ruleset required-check set. Public repositories expose
these fields without it.

## Behavior

- `pr view` fails with the typed error when the merge commit is unreadable.
- `pr checks` fails with the typed error when the rollup and required set are
  unreadable and no rows are visible; it never reports a synthesized pending
  required check.
- `pr wait-checks` fails immediately with the typed error instead of waiting
  to its deadline.
