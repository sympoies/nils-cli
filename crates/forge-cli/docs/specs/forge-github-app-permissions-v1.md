# GitHub App permissions for read commands

When GitHub reports "Resource not accessible by integration", `pr view`,
`pr checks`, `pr wait-checks` and the `pr merge` gate identify the failed read.
The error code is `github_permission_denied` (exit 65).

## Repository permissions by REST endpoint

| Read | GitHub App permission |
| --- | --- |
| [Check runs for a reference](https://docs.github.com/en/rest/checks/runs#list-check-runs-for-a-git-reference) | `checks: read` |
| [Combined commit status](https://docs.github.com/en/rest/commits/statuses#get-the-combined-status-for-a-specific-reference) | `commit statuses: read` |
| [Rules for a branch](https://docs.github.com/en/rest/repos/rules#get-rules-for-a-branch) | `metadata: read` |
| [Workflow runs](https://docs.github.com/en/rest/actions/workflow-runs#list-workflow-runs-for-a-repository) | `actions: read` |

For GraphQL fields such as `mergeCommit`, `headRefOid`, `statusCheckRollup`
and `branchProtectionRule`, the message says the permission is unknown.
GitHub's [App permission guide](https://docs.github.com/en/apps/creating-github-apps/registering-a-github-app/choosing-permissions-for-a-github-app#choosing-permissions-for-graphql-api-access)
does not specify a grant for each of these fields.

## Behavior

- If the rollup is inaccessible, `pr checks` reads the head, check runs and
  commit statuses. It can report visible rows when those reads succeed.
  A refused read or an empty fallback fails without inventing a pending check.
- A denied workflow lookup stops the check even when the rollup is empty.
  Other workflow lookup failures retain their best-effort handling.
- `pr wait-checks` stops on a permission error. `pr merge` sends no merge
  request when the gate encounters one. Rate limits keep their own error code.
