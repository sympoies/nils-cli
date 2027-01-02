# forge-cli Spec v1

## Reading map

- [Identity policy](#optional-identity-policy) and [bootstrap recovery](#bootstrap-recovery)
- [Purpose](#purpose), [scope](#scope), and [provider parity](#provider-parity-model)
- [Command naming and topology](#naming-and-topology) and the [atomic operation contracts](#atomic-op-surface)
- [PR delivery macro](#macro-pr-deliver) and [lock-down policy](#lock-down-policy)
- Output contracts: [activity](#activity-output-contract), [search](#search-output-contract),
  [inbox](#inbox-output-contract), and [conformance](#cli-output-contract-conformance)
- [Exit codes](#exit-code-map), [configuration](#configuration), and [rate limits](#graphql-rate-limit-gate)
- [Timeline comments](#editing-timeline-comments) and [provider detection](#provider-detection)
- [Migration plan](#migration-plan-agent-runtime-kit-skills--forge-cli),
  [testing strategy](#testing-strategy), and [open questions](#open-questions--v2-candidates)
- Read metadata: [automation](#automation-read-metadata) and
  [repository inventory and security](#repository-inventory-and-security-reads)

## Optional identity policy

`identity explain` and `identity doctor` expose the versioned shared
[forge identity contract](../../../nils-common/docs/specs/forge-identity-policy-v1.md).
A configured user policy enforces starting-principal selection and typed refusal
across managed API/Git calls. With no policy file, existing authentication and
Git behavior remain unchanged. The policy contains metadata and credential
reference names only; session binding and environment-specific installation are
separate phases.

## Bootstrap recovery

Explicit `repo bootstrap --file` inputs are staged even when ignored by Git.
`--abandon` archives an incomplete receipt and its checkout under the operation
lock without deleting the remote. It refuses completed receipts and an existing
archive. Operators must inspect the remote and remove or reuse an empty remote;
an attempted push may have populated it. `--abandon` conflicts with `--resume`
and cannot be combined with `--dry-run`.

## Purpose

This spec is the canonical contract for `forge-cli`, a new binary in the
`nils-cli` workspace. `forge-cli` provides a provider-neutral surface for
the remote forge operations that today are run directly against `gh` and
`glab` from agent-runtime-kit skills (PR/MR lifecycle, Issue lifecycle, CI
wait). Two backends ship together: GitHub (wraps `gh`) and GitLab
(wraps `glab`). Behaviour, validation, and exit semantics are identical
across backends; only the underlying subprocess and the rendered help
text differ.

Goals:

- Replace ad-hoc `gh`/`glab` invocations scattered across agent-runtime-kit
  skills with one binary that enforces branch / body / state policy at
  the type level.
- Manage provider labels from a caller-supplied machine-readable catalog
  without making `forge-cli` the taxonomy source of truth.
- Make the GitHub and GitLab lanes byte-identical from the caller's
  point of view (same flags, same envelope, same exit codes).
- Codify defaults that were previously only described in skill
  Markdown (PR body sections, branch naming, required-check gating,
  draft → ready → merge ordering).
- Stay a thin wrapper: every action delegates to `gh` or `glab` as a
  subprocess. No direct REST client, no extra auth surface, no separate
  rate-limit handling. Auth / SSO / enterprise hosts come from the
  user's existing `gh auth login` and `glab auth login` state.

Non-goals (v1):

- Release deletion and editing, and GitLab releases.
- Arbitrary `gh api` / GitLab REST passthrough — no escape hatch in v1
  on purpose; if a workflow needs it, the call belongs in a focused
  follow-up op, not a generic shim. **Deferred to v2** — see "Open
  questions / v2 candidates" for the re-evaluation criteria. v1
  callers that need a non-CRUD call must keep using `gh api` / `glab
  api` directly from the bash shell until then.
- Issue *macros* beyond create/view/edit/comment/close/reopen — dispatch
  orchestration stays in agent-runtime-kit skills for now.

## Scope

In scope (v1):

- Personal work discovery: `inbox list`, `inbox status`, and
  `inbox next` across GitHub and GitLab.
- Personal activity discovery: `activity commits`, `activity events`, and
  `activity summary`. These v1 personal commands ship GitHub only, with GitLab
  and local backends kept as explicit provider seams for later expansion.
- Repository/project activity discovery: `activity feed` across GitHub and
  GitLab. It normalizes commit and repository/project event surfaces while
  preserving provider-specific event vocabulary.
- PR/MR lifecycle: `create`, `view`, `list`, `edit`, `comment`, `review`,
  native `reviews` read, `ready`, `merge`, `close`.
- PR/MR checks: `pr checks` (one-shot snapshot) and `pr wait-checks`
  (blocking poll until terminal). A `backend_rate_limited` read inside the
  poll is transient: the wait sleeps (honouring `Retry-After` /
  `X-RateLimit-Reset` when the backend output carries one, never for less than
  the poll interval, otherwise doubling the poll interval up to five minutes),
  never past the timeout budget, then re-reads. A throttle that lasts to the
  deadline ends the wait with that `backend_rate_limited` error
  (`UNAVAILABLE 69`), not `checks_timeout` or `checks_not_registered`.
- Issue lifecycle: `issue create`, `view`, `events`, `label-events`, `edit`, `comment`, `close`,
  `reopen`.
- Program tracker maintenance: `issue tracker lint`, `graph`, and `tick`
  check a tracker issue's phase table, regenerate its dependency graph block,
  and tick one row without rewriting the whole body.
- Repository label lifecycle: `label list`, `label audit`, and
  `label ensure`.
- Repository helpers: read-only `repo view`, the explicitly governed
  `repo push-default` delivery exception, the GitHub merge-freeze record
  `repo freeze start|end|status`, and GitHub repository webhooks
  `repo hook` and `org hook` (list, set-url, set-active, batch, and `org hook create`).
- Macro ops: `pr deliver` (kind = `feature` | `bug` | `chore` | `docs` | `ci` | `refactor` | `test`), composing the
  atoms above into the agent-runtime-kit standard "open draft → wait CI →
  ready → merge → cleanup" flow.

Out of scope (v1): inbox mutations, release deletion/editing, label deletion or
rename-by-default, raw REST
passthrough, issue macros, repo creation, and creating or deleting protection rules. `pr
review` posts an outcome comment by default — recording the supplied decision in
the comment without invoking provider-native approval / request-changes state —
and its opt-in `--submit-review` flag submits a native GitHub pull request review
event (`COMMENT` / `APPROVE` / `REQUEST_CHANGES`). With `--thread-file`, it can
also create resolvable GitHub review threads for actionable findings; this stays
GitHub-only because GitLab has no equivalent single review verb/thread mutation
contract in v1. Each remaining out-of-scope item would either widen the parity
gap (GitLab has no equivalent today) or remove the "lock down behaviour" value
(REST passthrough = same as `gh api` + rename).

## Provider parity model

`forge-cli` is a *router + wrapper*, not a client.

- Provider, authority, and repository location are resolved together from
  explicit `--provider` / `--host` / `--repo` inputs and the selected Git
  remote. Unknown or conflicting authorities fail closed as specified under
  "Provider detection"; v1 does not auto-fall-back to HTTPS-only
  Gitea/Forgejo even when the URL shape would permit it.
- All provider API calls go through the backend subprocess. The governed
  `repo push-default` operation additionally invokes local `git` for validation,
  one expected-old-OID compare-and-swap fast-forward, and remote-ref read-back. `forge-cli` does
  not open HTTP sockets, does not hold tokens, and does not write to
  the user's `~/.config/gh` or `~/.config/glab`.
- Backend stdout (typically `--json` from `gh`/`glab`) is parsed and
  re-rendered through the workspace's `cli_contract` envelope. Backend
  stderr is captured; on failure the relevant tail is included in
  `data.error.detail` with secrets redacted (see "Output contract"
  below).
- Backend invocations always force `--json <fields>` (gh) or
  equivalent JSON-bearing flags (glab) where supported. When a `glab`
  subcommand does not support `--json` in the installed version,
  `forge-cli` falls back to text parsing wrapped behind a typed parser
  module so that the brittle bit is isolated.

Parity matrix (v1):

| forge-cli op                                                            | github backend                                                                                                                                                                | gitlab backend                                                         | Parity                                                                                                                                                                   |
| ----------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `pr create`                                                             | `gh pr create --draft`; qualified user forks use `<user>:<branch>`                                                                                                            | `glab mr create --draft`                                               | exact for unqualified heads; qualified heads are a GitHub-only seam                                                                                                      |
| `pr view <id>`                                                          | `gh pr view <id> --json …`                                                                                                                                                    | `glab mr view <id> -F json`                                            | exact                                                                                                                                                                    |
| `pr list`                                                               | `gh pr list --json …`                                                                                                                                                         | `glab mr list -F json`                                                 | exact                                                                                                                                                                    |
| `pr edit <id>`                                                          | `gh pr edit <id> …`                                                                                                                                                           | `glab mr update <id> …`                                                | exact                                                                                                                                                                    |
| `pr comment <id>`                                                       | `gh pr comment <id> --body …`                                                                                                                                                 | `glab mr note <id> --message …`                                        | exact                                                                                                                                                                    |
| `pr comment-edit <comment-id>`                                          | GitHub issue-comment REST edit                                                                                                                                                | GitLab merge request note REST edit                                    | edited body                                                                                                                                                              |
| `pr review <id>`                                                        | guard `gh api …/pulls/{id}`, then outcome comment, native review, or GraphQL pending review + review thread(s) + submit with `--thread-file`                                  | `glab mr note create <id> --message … --resolvable=false`              | outcome comment, native review event, or resolvable review threads (`--thread-file`, GitHub-only); optional issue mirror                                                 |
| `pr review edit <id> …`                                                 | Read review and actor, then update the owned submitted review body                                                                                                            | unsupported in v1                                                      | Dry-run reads the target and shows before and after bodies without writing                                                                                               |
| `pr review validate [id]`                                               | local review body/thread-file validation; with `--check-diff`, `gh api repos/{repo}/pulls/{id}/files`                                                                         | local validation only; `--check-diff` unsupported in v1                | schema/privacy preflight plus optional GitHub diff-coordinate validation                                                                                                 |
| `pr ready <id>`                                                         | `gh pr ready <id>`                                                                                                                                                            | `glab mr update <id> --ready`                                          | exact                                                                                                                                                                    |
| `pr review-threads list <id>`                                           | `gh api graphql` (`reviewThreads` connection)                                                                                                                                 | `glab api …/merge_requests/<iid>/discussions`                          | normalized thread state                                                                                                                                                  |
| `pr review-threads resolve <id> --thread …`                             | `gh api` REST reply when a note is supplied, then GraphQL `resolveReviewThread`                                                                                               | unsupported in v1                                                      | GitHub-only seam                                                                                                                                                         |
| `pr review-threads reply <id> --thread …`                               | `gh api` REST review-comment reply                                                                                                                                            | unsupported in v1                                                      | GitHub-only seam                                                                                                                                                         |
| `pr reviews <id>`                                                       | `gh api graphql` (native `reviews` connection plus `headRefOid`)                                                                                                              | unsupported in v1                                                      | GitHub-only normalized current-head/stale review snapshot                                                                                                                |
| `pr pending-review inspect <id> --review …`                             | PR view + exact-node complete paginated body/inline-comment snapshot                                                                                                          | unsupported in v1                                                      | GitHub-only receipt-aware read with stable snapshot digest                                                                                                               |
| `pr pending-review resume-submit <id> …`                                | exact pending snapshot CAS + `submitPullRequestReview`, or submitted-review read-back                                                                                         | unsupported in v1                                                      | GitHub-only idempotent recovery for one receipt-bound transaction                                                                                                        |
| `pr pending-review submit <id> …`                                       | exact pending snapshot CAS + `submitPullRequestReview`                                                                                                                        | unsupported in v1                                                      | GitHub-only guarded unmarked adoption that preserves inline content                                                                                                      |
| `pr pending-review discard <id> …`                                      | exact pending snapshot CAS + `deletePullRequestReview`                                                                                                                        | unsupported in v1                                                      | GitHub-only destructive recovery with distinct inline-content-loss confirmation                                                                                          |
| `pr pending-review delete <id> --review …`                              | PR view + complete pending-only membership snapshot + exact-target final read with content/viewer/comment guards + `deletePullRequestReview`                                  | unsupported in v1                                                      | GitHub-only recovery for one confirmed-abandoned own pending review; inline drafts need a count-bound confirmation                                                       |
| `pr review-dismiss <id> --review-id …`                                  | PR view + REST review read + designated-PASS admission + `gh api user` + `PUT …/reviews/{id}/dismissals`                                                                      | unsupported (no review dismissal)                                      | GitHub-only governed dismissal of one configured automated CHANGES_REQUESTED review                                                                                      |
| `pr tasks <id>`                                                         | `gh pr view <id> --json number,url,body`                                                                                                                                      | `glab mr view <id> -F json` (`description`)                            | normalized task-list state                                                                                                                                               |
| `pr merge <id>`                                                         | `gh pr merge <id> --squash --delete-branch`                                                                                                                                   | `glab api --method PUT .../merge` after gates                          | exact (method honoured per repo cfg)                                                                                                                                     |
| `pr dequeue <id>`                                                       | GitHub GraphQL `dequeuePullRequest` with a queue read before and after                                                                                                        | unsupported                                                            | [Guarded queue removal](forge-merge-v1.md#pr-dequeue)                                                                                                                    |
| `pr close <id>`                                                         | `gh pr close <id>`                                                                                                                                                            | `glab mr close <id>`                                                   | exact                                                                                                                                                                    |
| `pr reopen <id> --expected-head <sha>`                                  | `gh pr reopen <id>`                                                                                                                                                           | `glab mr reopen <id>`                                                  | exact                                                                                                                                                                    |
| `pr checks <id>`                                                        | `gh pr checks <id> --json …` plus `--required` for gating                                                                                                                     | `glab mr view -F json` + `glab api .../pipelines/<id>/jobs`            | emulated on GitLab                                                                                                                                                       |
| `pr wait-checks <id>`                                                   | poll exact-head REST checks against configured base-branch requirements                                                                                                       | poll structured MR pipeline/jobs snapshot                              | emulated; same envelope                                                                                                                                                  |
| `issue create`                                                          | `gh issue create …`                                                                                                                                                           | `glab issue create …`                                                  | exact                                                                                                                                                                    |
| `issue view <id>`                                                       | `gh issue view <id> --json …`                                                                                                                                                 | `glab issue view <id> -F json`                                         | exact                                                                                                                                                                    |
| `issue events <id>`                                                     | `gh api graphql` query for issue timeline items                                                                                                                               | unsupported                                                            | GitHub only                                                                                                                                                              |
| `issue label-events <id> [--label NAME]`                                | `gh api graphql` query for issue or pull request label changes                                                                                                                | unsupported                                                            | GitHub only                                                                                                                                                              |
| `issue edit <id>`                                                       | `gh issue edit <id> …`                                                                                                                                                        | `glab issue update <id> …`                                             | exact                                                                                                                                                                    |
| `issue comment <id>`                                                    | `gh issue comment <id> --body …`                                                                                                                                              | `glab issue note <id> --message …`                                     | exact                                                                                                                                                                    |
| `issue comment-edit <comment-id>`                                       | GitHub issue-comment REST edit                                                                                                                                                | GitLab issue note REST edit                                            | edited body                                                                                                                                                              |
| `issue close <id>`                                                      | `gh issue close <id>`                                                                                                                                                         | `glab issue close <id>`                                                | exact                                                                                                                                                                    |
| `issue reopen <id>`                                                     | `gh issue reopen <id>`                                                                                                                                                        | `glab issue reopen <id>`                                               | exact                                                                                                                                                                    |
| `issue tracker lint <id>`                                               | `issue view`, plus one `issue view` per referenced issue with `--check-state`                                                                                                 | same                                                                   | exact (grammar is provider-neutral)                                                                                                                                      |
| `issue tracker graph <id>`                                              | `issue view`; with `--write`, `issue edit --body`                                                                                                                             | `issue view`; with `--write`, `issue update --description`             | exact                                                                                                                                                                    |
| `issue tracker show <ref>`                                              | `issue view`                                                                                                                                                                  | `issue view`                                                           | exact                                                                                                                                                                    |
| `issue tracker tick <id>`                                               | `issue view` + `issue edit --body`; with `--comment-file`, the `issue comment` call                                                                                           | `issue view` + `issue update --description`; `issue note`              | exact                                                                                                                                                                    |
| `label list`                                                            | `gh label list --json …`                                                                                                                                                      | paged `glab label list --output json --per-page … --page …`            | exact                                                                                                                                                                    |
| `label audit`                                                           | read labels, compare with caller catalog                                                                                                                                      | same                                                                   | exact                                                                                                                                                                    |
| `label ensure`                                                          | `gh label create/edit`                                                                                                                                                        | `glab label create/edit`                                               | exact (no delete/rename by default)                                                                                                                                      |
| `auth status`                                                           | `gh auth status --hostname <authority>`                                                                                                                                       | `glab auth status --hostname <authority>`                              | exact (text → typed)                                                                                                                                                     |
| `repo view`                                                             | `gh repo view <slug-or-host/slug> --json …`                                                                                                                                   | `glab repo view <slug-or-https-url> -F json`                           | exact                                                                                                                                                                    |
| `repo push-default`                                                     | local Git validation/push plus host-qualified `gh repo view --json …` default-branch resolution                                                                               | local Git validation/push plus host-qualified `glab repo view -F json` | exact; no provider force path                                                                                                                                            |
| `repo freeze` (start, end, status)                                      | `gh label list/create`, `gh issue create/list/close` on the `merge-freeze` label                                                                                              | `provider_unsupported`                                                 | GitHub-only in v1                                                                                                                                                        |
| `repo archive` / `repo unarchive`                                       | read + `gh api -X PATCH repos/<slug> -f archived=true\|false` + read-back                                                                                                     | read + `glab api POST projects/<id>/archive\|unarchive` + read-back    | exact; an already-matching state is a noop (`changed=false`)                                                                                                             |
| `repo delete`                                                           | read + `gh api -X DELETE repos/<slug>` + read-back (404 = gone)                                                                                                               | read + `glab api DELETE projects/<id>` + read-back                     | exact; `--confirm` required and must match the target; non-archived refused without `--allow-unarchived`; never prompted                                                 |
| `repo ruleset` (list, get)                                              | GitHub repository rulesets REST API                                                                                                                                           | `provider_unsupported`                                                 | Selected identity required. Includes inherited policy.                                                                                                                   |
| `repo ruleset` (replace)                                                | GitHub ruleset PUT                                                                                                                                                            | `provider_unsupported`                                                 | Complete JSON file, digest guard and verified readback.                                                                                                                  |
| `repo branch-protection` (list, get)                                    | GitHub GraphQL BranchProtectionRule                                                                                                                                           | `provider_unsupported`                                                 | Paginated rule IDs and patterns, allowance IDs and check bindings.                                                                                                       |
| `repo branch-protection` (replace)                                      | GitHub GraphQL updateBranchProtectionRule                                                                                                                                     | `provider_unsupported`                                                 | Complete JSON file, digest guard and verified readback.                                                                                                                  |
| `repo settings` (view, diff, apply)                                     | read + `gh api repos/<slug>`; `apply` PATCHes only the differing keys and reads back; vulnerability alerts, security updates and CodeQL default setup use their own endpoints | `provider_unsupported`                                                 | GitHub-only; the baseline TOML drives drift detection (`diff` exits `10` on drift, `--org` scans non-archived non-fork repos); booleans transmit typed, never as strings |
| `repo hook`, `org hook` (list, set-url, set-active, batch; org: create) | `gh api repos/<slug>/hooks…` and `gh api orgs/<org>/hooks…` (reads; `PATCH` of only `url` or only `active`; `POST` for create)                                                | `provider_unsupported`                                                 | GitHub-only; the secret is never output, and only `create` sends one (from an environment variable)                                                                      |
| `inbox list`                                                            | `gh search prs/issues --json …`                                                                                                                                               | `glab api --hostname <host> …`                                         | normalized aggregation                                                                                                                                                   |
| `inbox status`                                                          | same provider reads as `inbox list`                                                                                                                                           | same provider reads as `inbox list`                                    | bounded counts                                                                                                                                                           |
| `inbox next`                                                            | same provider reads as `inbox list`                                                                                                                                           | same provider reads as `inbox list`                                    | ranked bounded subset                                                                                                                                                    |
| `activity commits`                                                      | `gh api search/commits`                                                                                                                                                       | unsupported in v1                                                      | GitHub-only seam                                                                                                                                                         |
| `activity events`                                                       | `gh api users/<login>/events[/public]`                                                                                                                                        | unsupported in v1                                                      | GitHub-only seam                                                                                                                                                         |
| `activity feed`                                                         | `gh api repos/<owner>/<repo>/commits` + repository activity REST                                                                                                              | `glab api projects/:id/repository/commits` + project events            | normalized open vocabulary                                                                                                                                               |
| `activity summary`                                                      | `gh api graphql` contribution query                                                                                                                                           | unsupported in v1                                                      | GitHub-only seam                                                                                                                                                         |
| `pr deliver`                                                            | macro: exact user/repository-aware lookup → `pr create` or adopt → `pr wait-checks` → `pr ready` → `pr merge`                                                                 | branch lookup → same remaining composition                             | exact for unqualified heads; qualified user-fork lookup is a GitHub-only seam                                                                                            |

### GitHub ruleset inspection

`repo ruleset list` follows every page, including inherited rulesets. The
`source_type` and `source` fields distinguish the repository from its organization.
`repo ruleset get 7 --format json` returns the rule under `data.ruleset` and
a lowercase SHA-256 digest under `data.digest`. The digest covers the ID and
visible state as compact JSON `{id, fields}` with sorted keys and unordered
lists sorted by compact JSON, retaining duplicates. It excludes
`_links`, `node_id`, `created_at`, `updated_at`, `source`, `source_type` and
the caller-specific `current_user_can_bypass`.
Ownership is checked separately. A missing `bypass_actors` sets `bypass_actors_visible=false`.

Both commands require enforced `api_read` and keep one verified principal,
profile, actor, host and repository. No ambient account or alternate profile
is used. [GitHub ruleset reads](https://docs.github.com/en/rest/repos/rules#get-a-repository-ruleset)
require Metadata read or Rulesets read for fine-grained tokens. GitHub only
returns bypass actors to callers with ruleset write access. HTTP 403, 404
and unreadable responses return `protection_unknown`, never an empty result.

### GitHub ruleset replacement

Preview with `repo ruleset replace 7 --file rules.json --dry-run --format json`.
Use the returned `digest` as `--expected-digest` when applying. Both preview
and an identical plan report `changed=false` with the writable `before` and
`after` states, current `digest` and `desired_digest`. A missing or stale
digest on apply returns `protection_stale`. Preview and an identical plan need only `api_read`.
A changed plan also needs `protection_write` and
[GitHub Administration write](https://docs.github.com/en/rest/repos/rules#update-a-repository-ruleset).
Without the operation, the CLI returns `identity_operation_denied` before the PUT.
The audit records the PUT as `protection_write` and the reads as `api_read`.

The operation is off unless explicitly listed in the selected profile's
`operations`. Existing configurations continue to work without granting it.
Neither `api_write` nor `protection_write` grants the other. GitHub App
credentials cannot grant protection writes. Upgrade every binary that reads
the identity configuration before listing `protection_write`. Older binaries
reject the entire policy with `identity_policy_invalid` on an unknown operation.

Supply the complete replacement object. For example, the following branch
policy requires one app-bound check and has no bypass actors.

```json
{
  "name": "checks",
  "target": "branch",
  "enforcement": "active",
  "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] } },
  "bypass_actors": [],
  "rules": [{
    "type": "required_status_checks",
    "parameters": {
      "strict_required_status_checks_policy": true,
      "do_not_enforce_on_create": false,
      "required_status_checks": [{ "context": "unit", "integration_id": 42 }]
    }
  }]
}
```

All six top-level fields are mandatory. Branch and tag targets support
`ref_name` with both lists. Each actor requires `actor_type`, `actor_id`
(null for DeployKey and OrganizationAdmin) and `bypass_mode`. Use explicit
empty lists to clear values. The supported rules without parameters are
creation, deletion, required linear history, required signatures and
non-fast-forward. Supply all required deployment and merge queue parameters.

An update rule can omit `parameters`. Each status check needs a context.
Its `integration_id` and the policy flag `do_not_enforce_on_create` are optional.
Pull requests require the five mandatory GitHub parameters. Optional merge
methods, dismissal restrictions, extra approval and required reviewers
are preserved. These [GitHub REST schema](https://github.com/github/rest-api-description/blob/main/descriptions/api.github.com/api.github.com.json)
options stay absent when omitted. Null is refused and an explicit value
differs from omission during digest checks and verification. Other variants,
push rules, unknown fields and incomplete input fail with
`protection_invalid`. Unsupported or hidden current fields return
`protection_unreadable`. Parent policy returns `ruleset_inherited`.

### Protection write verification

GitHub offers no atomic digest precondition. A concurrent edit between the
last read and the write can be overwritten. Each changed plan sends one
request, then reads the same ID independently. Every submitted field must
match. An uncertain acknowledgement returns `protection_outcome_unknown`,
a failed verification read returns `protection_readback_unverified` and
different state returns `protection_readback_mismatch`. Inspect with get
before acting again. The error includes the current and desired digests,
plus `observed_digest` when readable. There is no replay, queue or rollback.

### GitHub branch protection inspection

`repo branch-protection list --format json` returns `rules` with each
GraphQL node ID and pattern across all pages. Use the rule ID, including
for wildcard patterns. An empty response without `viewerCanAdminister`
returns `protection_unknown`. The CLI never infers absence from HTTP 403
or 404, a missing node, a GraphQL error or partial data.

`repo branch-protection get RULE_ID --format json` verifies the node type
and repository and requires `viewerCanAdminister=true` on every node page.
It returns `id`, `rule` and the SHA-256 `digest` of the ID and complete writable
rule using the same ordering as rulesets. It reads every page of push,
dismissal and both bypass allowances into actor ID lists. Incomplete actor
references return `protection_unknown`.

Each required check retains its context and app node ID as `appId`.
For inspection, `get` displays an explicit null `app` as `appId: "any"`.
That display value cannot establish the binding for replacement.
An omitted app or an app object without an ID is unreadable.
Omitting `appId` on update would allow GitHub to infer a recent app.
The legacy `requiredStatusCheckContexts` is excluded because it loses
the app binding. The rule ID supplies `branchProtectionRuleId` separately
and the optional correlation field `clientMutationId` is unused.

An explicit null `requiredApprovingReviewCount` is preserved only when
`requiresApprovingReviews` is false. A null `requiredDeploymentEnvironments`
likewise requires `requiresDeployments` to be false. A null `requiredStatusChecks`
list requires `requiresStatusChecks` to be false. Omission of any of these
fields is unreadable. Confirm the null representations in isolated acceptance.

These [GitHub GraphQL operations](https://docs.github.com/en/graphql/reference/branches)
require a selected principal with `api_read` and access to the repository,
rules and referenced actors. Use a credential with repository Administration
read access. The GraphQL reference does not establish the minimum token
permissions for every nested field. Confirm them during isolated acceptance.

### GitHub branch protection replacement

Use the complete `data.rule` object from get as the file, retaining all
26 settings. For example, edit only the review count in a local copy,
then preview the replacement.

```bash
forge-cli repo branch-protection get "$rule_id" --format json |
  jq '.data.rule | .requiredApprovingReviewCount = 2' > rule.json
forge-cli repo branch-protection replace "$rule_id" --file rule.json --dry-run --format json
```

To apply, replace `--dry-run` with `--expected-digest` and the current
digest. The ruleset preview, digest guard, race, single-attempt and
verification outcomes above also apply here. Preview, an unchanged plan and
verification use only `api_read`. A changed plan also requires the explicit
`protection_write` grant described under ruleset replacement. The CLI refuses
a missing grant with `identity_operation_denied` before the GraphQL mutation.
The audit records the mutation as `protection_write`. GitHub requires
[repository administration or edit repository rules permission](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/managing-a-branch-protection-rule).
Use Administration write for a fine-grained credential and verify the
effective GraphQL grants in isolated acceptance. Existing GitHub App
mutation restrictions remain in effect.

The CLI rechecks the node type, ID and owning repository. The file must
keep the exact pattern, including wildcards (`protection_pattern_changed`
on drift). Missing, unknown, duplicate and unexpected null fields fail with
`protection_invalid`. Explicit empty lists clear the corresponding values.
The three nullable settings described under inspection retain their nulls
when disabled. Every check includes `appId`, including `"any"` for checks
that accept any source.

If GitHub returns a null `app` for a current required check, preview and
apply refuse with `protection_check_app_unknown` and name the check.
This applies even to an unchanged file. A null app on readback after an
acknowledged update yields `protection_readback_unverified` without retry,
even when the file requested `"any"`. Keep this refusal until isolated
readback distinguishes an unbound check from one bound to a hidden or
uninstalled app.

The [GraphQL update](https://docs.github.com/en/graphql/reference/branches#updatebranchprotectionrule)
sends every setting, including all four actor ID lists and each required
check's `context` and `appId`. The selector supplies `branchProtectionRuleId`.
The optional client correlation field `clientMutationId` is unused.
The legacy `requiredStatusCheckContexts` representation is excluded because
`requiredStatusChecks` already carries the contexts and app bindings.

Only the writable projection and node ID enter the digest. Repository and
type metadata establish ownership. Creator, database ID, matching refs,
conflicts and pagination metadata are provider output. A mutation error,
partial acknowledgement or lost response remains uncertain even when the
fresh read shows the requested state.

"emulated" means the backend's native command differs in shape, but
`forge-cli` normalises both into the same `cli.forge-cli.pr.checks.v1`
payload so callers can branch on `data.state` regardless of host.

GitLab capability status:

- Supported with stable JSON/API: PR/MR create, view, list, edit, comment,
  ready, close, checks, wait-checks, merge, deliver; issue create/view/edit,
  comment, close, reopen, tracker lint/graph/tick; label list/audit/ensure;
  auth status; repo view and
  governed repo push-default;
  inbox list/status/next; activity feed.
- Intentionally unsupported in v1: GitLab `activity commits`,
  `activity events`, `activity summary`, and `search` operations.
- Fragile fallback: branch-only `pr checks <branch>` / `pr wait-checks
  <branch>` without a repo/project path uses `glab ci status -b <branch>` text
  parsing and keeps the `glab_version_unsupported` guard. Numeric MR lifecycle
  paths use structured MR pipeline/jobs API data and do not depend on the text
  parser minor range.

## Naming and topology

- Crate: `nils-forge-cli` (matches the `nils-*` package convention).
- Binary: `forge-cli`.
- Library entry: `crates/forge-cli/src/lib.rs`.
- Wrapper (Homebrew formula bin): `wrappers/forge-cli`.
- Completions: `completions/zsh/_forge-cli`, `completions/bash/forge-cli`.

Command tree:

```text
forge-cli
├── pr
│   ├── create
│   ├── view
│   ├── list
│   ├── edit
│   ├── comment
│   ├── review
│   │   └── validate
│   ├── review-threads
│   │   ├── list
│   │   ├── resolve
│   │   └── reply
│   ├── reviews
│   ├── pending-review
│   │   ├── inspect
│   │   ├── resume-submit
│   │   ├── submit
│   │   ├── discard
│   │   └── delete
│   ├── review-dismiss
│   ├── ready
│   ├── merge
│   ├── close
│   ├── checks
│   ├── wait-checks
│   └── deliver           (macro)
├── issue
│   ├── create
│   ├── view
│   ├── edit
│   ├── comment
│   ├── close
│   ├── reopen
│   └── tracker
│       ├── lint
│       ├── graph
│       └── tick
├── activity
│   ├── commits
│   ├── events
│   └── summary
├── label
│   ├── list
│   ├── audit
│   └── ensure
├── inbox
│   ├── status
│   ├── list
│   └── next
├── repo
│   ├── view
│   ├── push-default
│   └── hook
│       ├── list
│       ├── set-url
│       ├── set-active
│       └── batch
├── org
│   └── hook
│       ├── list
│       ├── create
│       ├── set-url
│       ├── set-active
│       └── batch
├── auth
│   └── status
└── completion              (workspace standard)
```

Global flags (every subcommand):

- `--format text|json` (workspace standard).
- `--remote <name>` (default `origin`).
- `--provider github|gitlab|local` (override auto-detect).
- `--host <hostname[:port]>` — select a canonical forge authority. The input
  is an authority only: schemes, userinfo, paths, query strings, fragments,
  whitespace, control characters, malformed DNS labels, and invalid ports are
  rejected. HTTPS port `443` is normalized away; other ports are retained.
  With `--provider`, a valid custom authority is accepted unless it is
  positively identified as the other provider. Without `--provider`, the host
  must identify a supported provider.
- `--repo <path>` (override the remote-derived repository path). Repository-
  scoped commands validate `owner/name` for GitHub,
  `group[/subgroup...]/project` for GitLab, and a non-empty local-compatible
  path for Local; invalid paths return `DATA 65` with
  `error.kind=repo_invalid`. Repository-independent commands such as `auth
  status` and personal `activity` commands do not reject an otherwise
  irrelevant repository shape.
- `--store-root <path>` — root directory of the file-backed store used by
  `--provider local`. It overrides `FORGE_CLI_LOCAL_STORE`. A local command
  with neither set returns `UNAVAILABLE 69` with
  `error.code=local_store_unconfigured`. The flag does not affect GitHub or
  GitLab. See the [local provider contract](local-provider-contract-v1.md).
- `--dry-run` — render the backend command that *would* run plus all
  validation checks, but do not invoke it. Output envelope carries the
  exact argv under `data.plan` for atomic commands or `data.actions[].plan`
  for `label ensure`. `repo push-default` instead runs its read-only local and
  provider preflight and emits `pushed=false` with the exact `push_refspec`;
  it never invokes `git push` in dry-run mode. `issue tracker graph --write`
  and `issue tracker tick` likewise perform their provider read, so the planned
  change can be shown, and emit `written=false` with the write and comment
  calls under `data.actions[].plan`; they never invoke those calls in dry-run
  mode.
- `--caller-site <label>` — caller label recorded in identity audit records:
  1-64 bytes of `[a-z0-9._:-]`. It overrides `FORGE_CALLER_SITE`, where an
  empty value counts as unset. Any other value returns `DATA 65` with
  `error.code=caller_site_invalid` before any provider call. See the
  [identity audit contract](../../../nils-common/docs/specs/forge-identity-policy-v1.md#diagnostics-and-audit).

Every backend subprocess is bound to the resolved authority for that call.
`forge-cli` removes ambient `GH_HOST` and `GITLAB_HOST` from the child
environment, then sets the selected provider's variable (`GH_HOST` or
`GITLAB_HOST`) explicitly, so unrelated shell configuration cannot retarget a
request.

Inbox-local flags:

- `forge-cli inbox list|status --limit <n>` bounds each provider query family
  (default `30`).
- `forge-cli inbox next --limit <n>` bounds the returned ranked candidates
  (default `5`); provider reads still use at least `30` candidates.
- `--kind review|assigned|todo|authored|involved` is repeatable and selects
  inbox *reasons* (why an item appears). `involved` is opt-in because it can
  be broad on GitHub.
- `--item-type all|pr|issue` selects *result classes* (pull/merge requests vs
  issues) and is distinct from `--kind`. Default is `all`. PR-only mode skips
  GitHub issue searches and GitLab issue API calls; issue-only mode skips PR
  searches (GitHub review-requested is dropped). GitLab `todos` are kept when
  their `target_type` (or target URL) matches the selected item type;
  unclassifiable todos appear only in `all` mode.
- Global `--host` is rejected for `inbox list|status|next` with an actionable
  `provider_unsupported` error. Inbox has a separate multi-provider resolver;
  use inbox-local `--gitlab-host` for a non-default GitLab authority. GitHub
  Enterprise inbox search is unsupported in v1.
- `--gitlab-host <host>` is scoped to inbox commands only and is passed to
  every GitLab `glab api` invocation as `--hostname <host>`.
- When `--gitlab-host` is omitted, GitLab host resolution uses
  `FORGE_CLI_INBOX_GITLAB_HOST`, then GitLab remote inference, then
  `gitlab.com`.
- With no `--provider`, inbox queries both default providers. `--provider
  github|gitlab` narrows the inbox just as it narrows lifecycle commands, but
  inbox does not reuse the single-provider remote resolver internally.
- `--gitlab-vpn off|optional|required` controls an inbox-local GitLab
  readiness gate. `required` runs a readiness check before any GitLab backend
  call and reports `vpn_unavailable` without invoking `glab` when the check
  fails. `optional` may report a warning but still attempts GitLab. `off` is
  the default.
- `--gitlab-vpn-check tcp:<host>:<port>|cmd:<program>|openvpn` selects the
  readiness check. `tcp:` probes reachability, `cmd:` delegates to a local
  operator script, and `openvpn` verifies local OpenVPN CLI/profile
  prerequisites only; `forge-cli inbox` never starts or stops a VPN.
- `--gitlab-openvpn-profile <path>` is local-only input for probes. Profile
  paths are redacted from dry-run JSON, warnings, provider errors, cache files,
  issue records, and docs examples.
- `--gitlab-vpn-check-timeout <duration>` bounds readiness checks (default
  `2s`). `--provider-timeout <duration>` bounds GitLab inbox identity/API
  backend calls (default `20s`; `0s` disables). GitHub queries remain
  independent from GitLab timeout behavior.
- `--strict-providers` makes partial provider failure a non-zero
  `provider_failed` failure envelope with `error.details.providers[]`.
- `--cache-fallback` includes recent stale cached provider items when a
  selected provider is VPN-unavailable or times out. Cache fallback is opt-in,
  age-bounded by `--cache-max-age` (default `30m`), and disabled with
  `--no-cache`.

Activity-local flags:

- `forge-cli activity commits --user <login|@me> --since <date-or-datetime>
  --limit <n>` searches recent commits authored by the selected GitHub user.
- `forge-cli activity events --user <login|@me> --public-only --limit <n>`
  lists recent user events. Without `--public-only`, `@me` can use the
  authenticated user's event endpoint.
- `forge-cli --repo <owner/name|group/project> activity feed
  --since <date-or-datetime> --limit <n>` lists recent repository/project
  activity. GitHub reads commits plus repository activity; GitLab reads
  commits plus project events.
- `forge-cli activity summary --user <login|@me> --since <date-or-datetime>
  --limit <n>` summarizes commit contributions by repository.
- Activity limits are effective provider page sizes and are clamped to the v1
  per-page maximum of `100`.
- `@me` resolves through `gh api user`; `--dry-run` includes both the identity
  lookup and the data query under `data.plans[]`.

Label-local flags:

- `forge-cli label list --limit <n>` reads at most `<n>` provider labels and
  emits `cli.forge-cli.label.list.v1`. The limit is a provider-neutral total;
  GitLab advances `--page` with a maximum `--per-page 100` until the total is
  reached or a short page proves the catalog is exhausted.
- `forge-cli label audit --catalog <path> --limit <n>` compares provider
  labels to the caller-owned catalog and reports missing labels, color /
  description drift, and unknown shared labels.
- `forge-cli label ensure --catalog <path> [--update-existing]` creates
  missing labels and updates existing color / description drift only when
  explicitly requested. It never deletes or renames labels by default.
- `pr create` and `pr deliver` accept `--label <name>` repeatedly. Catalog
  validation is opt-in via `--label-catalog <path> --strict-labels`.
  The compatibility `state::do-not-merge` hold may coexist with one ordinary workflow
  `state::` label. It must still be known (or an allowed extension) and applicable
  to the target. Two ordinary states still conflict in an exclusive state group,
  with or without the hold. This shared selection rule applies to typed issue,
  PR, and MR label validation; it does not lift merge holds or change the catalog.

## Atomic op surface

The full machine-readable list lives in
[`forge-cli-ops-v1.yaml`](forge-cli-ops-v1.yaml). The linked operation contracts
below are the human-readable reference; the YAML is authoritative for
backend mapping, validation rules, and output schema versions.

### `release create` / `release upload`

See [publication and administration](forge-publication-admin-v1.md#release-create--release-upload) for this contract.

### `release delete-asset`

See [release asset deletion](forge-publication-admin-v1.md#release-delete-asset) for this contract.

### `release view` / `release edit` / `release delete`

See [release lifecycle operations](forge-publication-admin-v1.md#release-view--release-edit--release-delete)
for resolved target commits, guarded notes editing, version-tag protection,
explicit tag cleanup, verified readback, identity and failure contracts.

### `run approve`

`run approve <run-id> --pr <number> --expected-head <sha> --reason-file <path>`
checks the current GitHub PR head, source repository, run association and
`action_required` status or a `completed` status with an `action_required`
conclusion before requesting approval. The reason is included in
the output and must not contain secrets. A run no longer awaiting approval is
refused with `run-not-awaiting-approval`; GitLab is unsupported.

### `run rerun`

See [workflow run reruns](forge-run-rerun-v1.md) for identity-scoped GitHub
reruns, current PR-head fencing, single-write semantics, and attempt/job receipts.

### `run cancel`

`run cancel <run-id> --pr <number> --expected-head <sha>` cancels one
superseded GitHub workflow run. Before requesting cancellation it reads the
run and then the pull request, and refuses unless the pull request's current
head matches `--expected-head` (`pr_head_mismatch`), the run belongs to that
pull request's head repository and branch (`run_pr_mismatch`), and the run
head differs from the expected head (`run_is_current_head`: only a superseded
run can be cancelled, with no override). A run that already completed is a
no-op success with outcome `already_completed`. A run from a deleted fork,
where the provider reports a null head repository or branch, is refused by the
same ownership fence rather than as an invalid response.

`run cancel <run-id> --pr <number> --expected-head <sha> --current-head
--reason "<text>"` instead cancels a run at the current head, for a maintainer
freeing a runner pool:

- The run head must equal `--expected-head` (`run_not_current_head`).
- The run must be `queued` or `waiting`. An `in_progress` run is refused with
  `run_in_progress` unless `--force-running` is also given; any other
  non-completed status is refused with `run_status_not_cancellable`.
- `--reason` (1 to 2000 bytes, no credentials) and `--force-running` require
  `--current-head`.
- After the single cancel request, the reason is posted as a short pull request
  comment, only when the run is confirmed cancelled.
- The receipt adds `reason`, `comment_url` and `comment_error`. A failed
  comment, or a skipped one (`cancel_pending`, `run_not_cancelled`), is reported
  there and never replays the cancel.
- Without `--current-head` the superseded-only behaviour and receipt are
  unchanged.

`run cancel <run-id> --merge-group --expected-head <sha>` requests cancellation
of a superseded GitHub `merge_group` run. The full group commit and run ID
must match. The command derives the base branch from the run's
`gh-readonly-queue/<base>/pr-…` branch and reads its merge queue immediately
before the request. Any live entry with that head commit blocks cancellation
(`merge_group_live`). There is no live-entry override.

An entry with an explicit `headCommit: null` has no group commit to match. The command skips
it and checks the remaining entries. A missing queue, missing `headCommit`
field, malformed commit, partial response or additional page beyond the
first 100 entries blocks the write. PR options cannot be combined with this form.

The receipt identifies the run and `run_head_sha` and omits `pr` and
`current_head`. A `pending` outcome means the request was accepted and the
run may still be running. Only a confirmed cancellation yields `cancelled`.

A push or queue change can occur between the last read and the single
`POST .../actions/runs/<run-id>/cancel` request. The command requests `/cancel` only, never `/force-cancel`, and
never replays the write; a failed receipt read within
`--receipt-timeout-secs` (default 10) is reported in the receipt and never
fails the command. GitLab and local targets are unsupported.

### `run start-job`

`run start-job <pipeline-id> (--job-name <name> | --job <job-id>)
--expected-head <sha>` starts one manual job of one existing GitLab pipeline.
The project comes from the ordinary global flags. GitHub and local targets
return `provider_unsupported`.

Before the write the command refuses, with exit 65, unless:

- the pipeline commit equals `--expected-head` (`pipeline_head_mismatch`). The
  flag is optional only with `--dry-run` (`expected_head_required`);
- exactly one job of the pipeline has the exact name or id (`job_not_found`,
  `job_ambiguous`). All pages are read. Trigger jobs, which start a downstream
  pipeline, are not listed by the jobs API and are not found;
- the job is `manual` (`job_not_manual`). The job is read again immediately
  before the write.

The last read is not atomic with the write. GitLab uses the same request to
retry a finished job, so a job that another person starts and that ends between
that read and the write would run again.

`--dry-run` makes the same reads and shows the host, project, ref, commit, job
name and id, environment and planned request, without a write. The jobs API does not
return the environment, so it comes from the job's deployment record.
`environment_status` is `named`, `none` (GitLab has no deployment for the job)
or `unavailable` (the deployments could not be read). GitLab creates a
deployment only for a job that deploys: a job with `environment:action` `stop`,
`prepare`, `verify` or `access` also shows `none`.

The start request, [`POST /projects/:id/jobs/:job_id/play`](https://docs.gitlab.com/api/jobs/#run-a-job),
is sent at most once, with a 30-second limit. `glab api` does not retry, and the
rate-limit gate and the write queue do not apply to `glab` calls.

| Answer | Result |
| --- | --- |
| Success with a readable job | `outcome: started`. The job GitLab named is read once for `status` and `url`; a failed read is in `receipt_error`. `started_job_id` differs from `job_id` when GitLab ran the job as a new one. |
| 403 | `job_start_forbidden`, exit 65. GitLab uses one answer for a protected environment, a protected ref, an outdated deployment and a missing permission. |
| 400 while the deployment has pending approvals | `deployment_approval_required`, exit 65. |
| 401, 429 | `backend_unauthenticated`, `backend_rate_limited`, exit 69. |
| Any other 4xx except 408 | `job_start_refused`, exit 65. |
| Anything else: timeout, lost connection, 408, 5xx, unreadable answer | Unknown. The job is read once. If it left `manual`, the result is a success with `outcome: observed`, a null `started_job_id` and the cause in `start_error`; the start can be another person's. Otherwise `job_start_unknown`, exit 69, with `observed_status`. |

Refusal details carry `http_status`, `provider_message`, the job and the
environment. After `job_start_unknown`, inspect the job before any new start.
The command does not wait for the job to finish, set job variables, approve a
deployment or use another account.

### `workflow dispatch`

See [publication and administration](forge-publication-admin-v1.md#workflow-dispatch) for this contract.

### `comment edit` / `comment delete` / `comment redact`

See [publication and administration](forge-publication-admin-v1.md#comment-edit--comment-delete) for this contract.

See [maintainer redaction](forge-publication-admin-v1.md#comment-redact) for the explicit author/digest guarded timeline-comment replacement and edit-history limits.

### `pr create`

- Input: `--head <branch>` (default current branch; GitHub also accepts
  `<user>:<branch>` for a cross-fork head), `--base <branch>`
  (default repo default branch), `--title <str>`, `--body-file <path>`
  or `--body <str>`, `--kind feature|bug|chore|docs|ci|refactor|test`, `--draft` (default `true`),
  `--reviewer <user>...`, `--label <name>...`,
  `--label-catalog <path>`, `--strict-labels`.
- Validation (see "Lock-down policy" for the full list):
  - the branch, or the branch suffix of a qualified GitHub head, MUST match
    the semantic branch-name rule and align with `--kind`;
  - a qualified GitHub user MUST own the local branch's single upstream push
    repository on the selected GitHub authority; the full `<user>:<branch>`
    ref is preserved for provider dispatch, while local branch checks consume
    only the suffix;
  - immediately after creation, GitHub's `headRefName`, `headRefOid`, and
    `headRepository.nameWithOwner` MUST match the local branch, local commit,
    and upstream repository before success is reported;
  - title length ≤ 70 chars, no trailing whitespace;
  - body MUST contain non-empty configured H2 sections (defaulting to
    `## Summary` and `## Test plan`);
  - `## Test changes` and `## Provenance import`, when present, MUST pass
    the same declaration parsers used by review handoff. The same preflight
    applies to `pr deliver` and replacement bodies in `pr edit`;
    provider-backed comparison and provenance verification remain review gates;
  - working tree MUST be clean (`git status --porcelain` empty);
  - resolved local head branch MUST be pushed and remote-tracked.
- Output schema: `cli.forge-cli.pr.create.v1`,
  `data = { number, url, head, head_sha?, head_repository?, base, draft,
  title, kind, provider }`.

Qualified heads are deliberately a GitHub-only user-fork seam. GitHub CLI's
`gh pr create --head` contract accepts `<user>:<branch>` but does not support
an organization as the qualifier. `forge-cli` therefore does not advertise
`<owner>:<branch>` or organization-fork support. It validates only the
non-empty, single-qualifier structure locally, so provider-valid Enterprise
Managed User logins (including underscore suffixes) reach GitHub; provider
rejection remains authoritative for username grammar and account-type
distinctions that cannot be proven offline.

### `repo push-default`

See [default-branch publication](forge-default-push-v1.md#repo-push-default) for this contract.

### `repo hook` and `org hook`

See [webhook commands](forge-webhooks-v1.md) for this contract.

### `pr wait-checks`

See [checks and review reads](forge-checks-review-reads-v1.md#pr-wait-checks) for this contract.

### `pr review-threads` (read)

See [checks and review reads](forge-checks-review-reads-v1.md#pr-review-threads-read) for this contract.

### `pr reviews` (read)

See [checks and review reads](forge-checks-review-reads-v1.md#pr-reviews-read) for this contract.

Use `pr reviews <id> --review-id <database-id>` for a complete native review body when a summary
has `summary_truncated: true`. This opt-in read emits `cli.forge-cli.pr.review-get.v1`; the default
summary listing remains unchanged. The complete body is bounded to 64 KiB and returned with exact
review, repository, PR, author, commit, state, URL and observation bindings. See the same read contract
for completeness fields and typed refusals.

### Review transaction state and pending-review recovery

See [review transaction and handoff state](forge-review-state-v1.md#review-transaction-state-and-pending-review-recovery) for this contract.

### `pr review-handoff assign` / `inspect` / `check` / `surrender` / `recover`

See [review transaction and handoff state](forge-review-state-v1.md#pr-review-handoff-assign--inspect--check--surrender--recover) for this contract.

### `pr review-dismiss`

See [review publication and thread writes](forge-review-publication-v1.md#pr-review-dismiss) for this contract.

### `pr review-loop inspect` / `observe` / `extend` / `validate`

See [review transaction and handoff state](forge-review-state-v1.md#pr-review-loop-inspect--observe--extend--validate) for this contract.

### `pr pending-review delete` compatibility surface

See [review transaction and handoff state](forge-review-state-v1.md#pr-pending-review-delete-compatibility-surface) for this contract.

### `pr review`

See [review publication and thread writes](forge-review-publication-v1.md#pr-review) for this contract.

### `pr review edit`

GitHub accepts a numeric review database ID belonging to the selected PR. The
command reads the review and current identity, rejects another author or a
pending review, and updates the body. GitLab and local providers return
`provider_unsupported`. Dry-run performs the reads and returns the review ID,
URL, and before/after bodies without a mutation. Successful writes return the
review ID and URL.

### `pr review validate`

See [review publication and thread writes](forge-review-publication-v1.md#pr-review-validate) for this contract.

### `pr review-threads resolve` / `pr review-threads reply`

See [review publication and thread writes](forge-review-publication-v1.md#pr-review-threads-resolve--pr-review-threads-reply) for this contract.

### `pr merge`

See [pull request merge](forge-merge-v1.md#pr-merge) for this contract.

### `pr dequeue`

See [guarded queue removal](forge-merge-v1.md#pr-dequeue) for the required
head, reason, receipt, race window and non-success outcomes.

### `label audit` / `label ensure`

See [publication and administration](forge-publication-admin-v1.md#label-audit--label-ensure) for this contract.

### `issue tracker lint` / `graph` / `tick`

See [publication and administration](forge-publication-admin-v1.md#issue-tracker-lint--graph--tick) for this contract.

## Macro: `pr deliver`

Use `--no-review` to request a trusted exact-head delivery exception. The flag
requires an active allowlist, an authenticated delivery owner and successful
required checks. See [eligibility and merge verification](forge-merge-v1.md#review-exceptions).

`pr deliver` is the canonical end-to-end flow agent-runtime-kit's
`deliver-{feature,bug}-pr` skills compose today. It is implemented in
Rust so behaviour is fixed at the type level and identical across
providers.

Synopsis:

```text
forge-cli pr deliver \
  --kind feature|bug|chore|docs|ci|refactor|test \
  [--title <str>] [--body-file <path>] \
  [--base <branch>] [--head <branch>] \
  [--method squash|merge|rebase] \
  [--reviewer <user>...] \
  [--label <name>...] \
  [--label-catalog <path> --strict-labels] \
  [--timeout <duration>] \
  [--review-convergence[=<true|false>]] \
  [--no-merge]        # stop after wait-checks; useful in CI
  [--no-review]       # request an exact-head, owner-verified exception
```

Steps:

Before any step, `--strict-labels` validates `--label-catalog` and every
selected label against the provider target. This same pure preflight runs for
dry-run, create, and adopt delivery, so `label_catalog_missing` and related
label errors are returned before provider access in every mode.

1. `auth status` — fail-fast on missing auth.
2. `repo view` — resolve default branch, repo slug, default merge
   method override.
3. Exact head-and-base lookup (`pr list --state open --head <branch> --base
   <resolved-base>`) — when an
   open PR/MR already exists for the resolved head branch, the macro
   adopts it instead of creating: the create step (and its create-input
   gates) is skipped, an `adopt` step carrying the PR's `pr.view`
   payload is recorded, and the lifecycle resumes from step 5. The
   adopted PR's *actual* body (fetched via `pr view`) is re-validated
   against the body-section gate, and the branch-kind / clean-worktree /
   resolved-head push-state rules still apply. `--title` / `--body`
   inputs are ignored on adoption — the existing PR keeps its own.
   For a qualified GitHub `<user>:<branch>` head, `gh pr list --head` is not
   given the unsupported qualified syntax. Delivery lists a bounded open set
   and adopts only a row whose branch and `headRepository` exactly match the
   locally bound user/upstream repository; a same-named branch from any other
   fork is ignored. A saturated bounded result without that exact row fails
   closed instead of assuming absence. The subsequent `pr view` must still
   match branch, repository, local SHA, and the exact resolved base. The same
   base is revalidated after checks, after ready, and by merge;
   `--allow-non-default-base` authorizes only this value.
4. `pr create --draft` — atom; validates branch / title / body. Only
   runs when the lookup found nothing.
5. `pr wait-checks` — atom; blocks until terminal within one cumulative
   `--timeout` budget. Delivery uses the atom's required-only wait, so on
   GitHub a head with zero required checks and visible check rows is gated
   on all visible checks: pending visible checks keep it polling and failed
   visible checks block delivery. GitLab behavior is unchanged.
6. `pr ready` — atom; only if previous step is `success`.
7. `pr merge` — atom; honours `--method`, repo override, and the same resolved
   review-convergence policy as a direct merge. `--no-merge` performs no
   convergence wait because the merge phase is skipped.
8. Emit single envelope summarising every sub-step output under
   `data.steps[]` (`create` and `adopt` are mutually exclusive). The
   macro's own schema is `cli.forge-cli.pr.deliver.v1`.

Failure semantics:

- A failing step short-circuits the macro. The envelope still lists
  every step attempted, with the failing one's `ok = false` and the
  remaining ones omitted (not present in the array).
- The macro's outer exit code is the failing atom's exit code, not
  remapped. So `checks_failed` propagates as `RUNTIME 1`, `policy`
  violations propagate as `DATA 65`, and so on.

## Lock-down policy

These rules are enforced regardless of which backend runs. They are
declared in `forge-cli-ops-v1.yaml` (`validations:` per op) so the
backend implementations cannot diverge.

1. **Branch naming.** Feature work MUST be on `feat/<slug>`, bug work
   on `fix/<slug>`. Slug is `[a-z0-9][a-z0-9-]{1,63}`. Ticket prefix
   `abc-123-` is allowed inside the slug. `--kind` and the branch
   prefix MUST agree.

2. **Body schema.** PR/MR body MUST contain non-empty H2 sections named by
   `[body].summary_heading` and `[body].test_plan_heading`. Defaults are
   `## Summary` and `## Test plan`. Names match exactly, including the `##`
   prefix and following space; no synonyms are inferred. Order is not enforced; presence and
   non-emptiness are. Resolved headings must be distinct, single-line non-empty
   H2 headings; invalid values cause `invalid_config_value` (exit `DATA`) with
   the relevant configuration keys. The same resolved headings apply to `pr create`, body
   replacement in `pr edit`, `pr deliver --dry-run` preflight, and the actual
   provider body when `pr deliver` adopts an existing PR.

3. **Title length.** ≤ 70 characters, no trailing whitespace, no
   trailing punctuation other than `?`.

4. **Working tree.** `git status --porcelain` MUST be empty for
   `create`, `merge`, and `deliver`. (`view`/`list`/`comment` are
   read/append-only and do not check.)

5. **Push state.** The resolved head branch MUST be pushed to a
   remote-tracking branch before `create` or `deliver` runs.

6. **Default-branch protection.** PR/MR delivery remains the default.
   `forge-cli` refuses any unconstrained force-push, caller-controlled lease,
   delete, or direct merge
   into the repo default branch. The sole direct-delivery exception is
   `repo push-default`: one clean, locally verified signed commit on the exact
   expected remote base, one uniquely bound actual push destination, delivered
   with an exact old-OID compare-and-swap fast-forward and remote SHA read-back.
   `--allow-non-default-base` applies only to PR/MR base branches; no flag
   bypasses the default-branch force refusal.

7. **Draft → ready → merge ordering.** `pr merge` refuses to merge a
   draft. There is no `--merge-as-draft`. Callers MUST run `pr ready`
   first (or use `pr deliver`, which sequences them).

8. **Required-check gating.** `pr merge` re-checks required-check
   state immediately before invoking the backend, even if
   `pr wait-checks` was called earlier in the macro. This is the
   TTL-zero re-check that addresses the
   `github-pr-required-check-gating` operation record.

   On GitHub the merge gate and waiting polls use the newest Actions run
   across suites on the head only when the exact check name, app ID,
   workflow ID and triggering event all match. REST matches Actions runs
   to checks by suite ID. GraphQL reads the workflow and event from each
   suite. A passing job in another workflow or on another event cannot
   replace a failure. Start time determines order. The higher check run ID
   breaks ties and orders queued runs without a start time.

   Only reruns of one job replace each other. Jobs of one workflow run can
   share a name, and both APIs return only the latest run of each job in a
   suite, so rows in the same suite are different jobs and all of them count.
   If any suite on the head holds more than one row for a name, app, workflow
   and event, a row in another suite cannot be matched to one of those jobs
   and every row with that identity stays separate.

   Checks from other apps and checks with unknown identity stay separate,
   including when the Actions lookup fails or omits a suite. Commit
   statuses remain separate from check runs.

   **Absence is not success.** "All required checks passed" is vacuously
   true over an empty set, so a snapshot reporting no required checks
   *and* no visible check rows means nothing ran — not that everything
   passed. `pr merge` fails closed with `checks_not_registered`
   (`DATA 65`) and `pr wait-checks` treats the empty set as non-terminal,
   polling out its budget before reporting the same kind. Both accept
   `--allow-no-checks` (with a recorded `--allow-no-checks-reason`) for a
   repository that genuinely configures none.

   The predicate deliberately requires *both* halves. A repository can run
   CI without branch protection, producing zero required checks alongside
   visible rows; refusing those would block every such repository. What is
   refused is the case with nothing to fall back to, which is also what the
   provider reports during the check-registration window after a
   force-with-lease — the window in which delivery previously reported
   success against an unchecked head.

   With visible rows and no provider requirements, GitHub `pr deliver`
   waits on all visible checks. Standalone `pr merge` accepts optional
   failures by default. On GitHub a repository can opt in to additional
   requirements with `required = ["build", "lint"]` under `[checks]`.
   Merge reads the root `.forge-cli.toml` directly from the target branch
   on GitHub. This keeps a pull request from removing its own requirements
   and avoids relying on a stale checkout or the caller's global settings.

   Every listed name must match a check run or commit status on the exact
   head. All matching apps and same-name statuses count, alongside every
   provider requirement. A failure returns `checks_failed`. Pending or
   missing names return `checks_pending`, even with `--allow-no-checks`.
   Unlisted optional failures do not block merge. If present, `checks`
   must be a table and `checks.required` must be a non-empty array of
   non-blank strings. Either violation returns `invalid_required_checks_config`.
   A change to the list during merge requires a fresh attempt.

   The rule is provider-neutral, and on GitLab that is a behaviour change
   worth stating: an MR whose head has no pipeline — no `.gitlab-ci.yml`,
   excluded by `workflow:rules`, or pipelines disabled on a fork — reports
   the same empty snapshot and is now refused rather than merged. That is
   the intended reading of "absence is not success", and
   `--allow-no-checks`, or `[checks] none = true` with a `none_reason` in
   `.forge-cli.toml`, is the declared way to say a project has no CI.

9. **Merge method.** Default `squash`. Repo override allowed via
   `.forge-cli.toml` `[merge] method = "squash" | "merge" | "rebase"`.
   Per-invocation `--method` overrides the repo override; both are
   logged in `data.method`.

10. **Branch cleanup.** `pr merge` deletes the remote branch by
    default (`--delete-branch` on `gh`, `--remove-source-branch` on
    `glab`). Disable with `--keep-branch`. Local branch cleanup is
    out of scope for `forge-cli` and remains the bash wrapper's job
    in agent-runtime-kit skills.

11. **Portable paths.** PR/MR and issue title, body, and comment text MUST
    NOT embed a machine-local home path (`/Users/<owner>/…`,
    `/home/<owner>/…`). This mirrors the repo-side portable-paths file hook on
    the provider egress path so local paths cannot leak into provider content.
    The error `detail` enumerates each offending line and its `$HOME`-relative
    fix without echoing the original personal path. Literal container /
    CI-runner home roots (`/home/agent`, `/home/linuxbrew`, and the CI runner
    work root) are allowlisted — see the
    `no_local_path` entry in `forge-cli-ops-v1.yaml` for the exact list; set
    `FORGE_CLI_ALLOW_LOCAL_PATH=1` to bypass a verified false positive. Enforced
    by `pr create`, `pr edit`, `issue create`, `issue edit`, `pr comment`,
    `pr review`, and `issue comment`; `issue tracker graph --write` and
    `issue tracker tick` write through the `issue edit` and `issue comment`
    paths and inherit it.

12. **Opt-in native-review convergence.** `pr merge` and the merge step of
    `pr deliver` resolve `--review-convergence[=true|false]` over repo and
    global config. The default is off. In v1, configured bots use `observed`:
    an absent bot never waits or fails, while already-observed current-head
    review, live non-outdated thread, or unowned comment activity must stay quiet
    for `quiet_period`. New semantic activity restarts that window; marker-only
    forge-cli disposition replies, empty `COMMENTED` reviews, provider ids and
    timestamps, and resolve/outdated transitions do not. Reopening a live thread
    does restart the window. `timeout` bounds the complete active wait, including provider
    calls and rate-limit waits. Polling occurs at most once every 10 seconds.
    Current-head native `CHANGES_REQUESTED` fails with
    `review_changes_requested`; `COMMENTED`
    prose is never parsed as a verdict. Older-head reviews are returned as
    stale evidence. A head change during an active wait fails closed with
    `review_convergence_head_changed`; a missing initial provider head fails
    with `review_convergence_head_missing` before review collection. The
    complete paginated review plus thread/comment snapshot is read
    again immediately before merge; any digest drift fails with
    `review_convergence_activity_changed`, and incomplete or unknown provider
    data fails with `review_snapshot_incomplete`. Every review must carry a
    non-empty `commit.oid` before current-head/stale classification. For each
    reviewer, a later
    native `APPROVED` or `DISMISSED` supersedes an earlier request on the same head;
    `COMMENTED` does not alter that opinionated state. GitHub is the only
    supported provider in v1; an enabled policy elsewhere returns
    `provider_unsupported`.

13. **Review-thread gating.** `pr merge` (and the `pr deliver` merge
    step) fetches review threads during the final merge gates and refuses to
    merge while any **non-outdated** thread is unresolved
    (GitHub `reviewThreads`, GitLab resolvable discussions). An **outdated**
    unresolved thread (its anchored diff hunk changed) is mechanically
    dispositioned `stale` — recorded in the merge payload as
    `stale_thread_dispositions` (thread id, author, path, summary, rationale),
    never silently dropped — and no longer blocks, so an accumulation of stale
    bot threads can no longer wedge convergence. Bypass any remaining live
    threads with `--allow-unresolved-threads` plus a required
    `--allow-unresolved-threads-reason`, recorded as
    `unresolved_threads_override_reason`. The local provider has no
    thread model and passes trivially. The error `detail` lists each
    blocking (non-outdated) unresolved thread (author, file anchor, first line).

14. **Task-list gating.** `pr merge` (and the `pr deliver` merge step)
    parses GFM task-list items out of the PR/MR description fetched at
    merge time and refuses to merge while any `- [ ]` item is
    unchecked (`- [x]` / `- [X]` count as done, GitLab's `- [~]` as
    inapplicable; fenced code blocks are skipped). Bypass with
    `--allow-unchecked-tasks` plus a required
    `--allow-unchecked-tasks-reason`, which is recorded in the merge
    payload as `unchecked_tasks_override_reason`. Providers without a
    body model (local) pass trivially. The error `detail` lists each
    unchecked item (line number, text).

15. **Review-thread write ownership.** `pr review-threads reply` and
    `pr review-threads resolve` verify live GitHub writes by fetching the
    positional PR's review threads and confirming `--thread <id>` is present
    before posting a reply or resolving. `--dry-run` remains offline and skips
    this lookup.

16. **Pending-review recovery ownership and content binding.** `inspect`,
    `resume-submit`, guarded unmarked `submit`, and `discard` read the exact
    `--review` node plus every inline-comment page and bind mutations to the
    resulting snapshot digest, PR head, review commit, PR membership, and
    provider-native viewer identity. Receipt-bound automatic recovery adds only
    a missing ordered manifest suffix and never deletes a draft; an
    already-submitted matching run is idempotent success. Unmarked submit and all
    discard paths require explicit confirmation, with a distinct confirmation
    for inline-content loss. The compatibility `delete` additionally requires
    `--confirm-abandoned` and an exact bounded body/body-file value, retains only
    the target during complete membership pagination, re-fetches the exact node,
    and refuses any inline comment. These provider-native viewer fields support
    both user and GitHub App installation actors without `GET /user`. GitHub
    exposes no content CAS on delete/discard, so the documented
    final-read-to-delete race remains after exact snapshot guards.

17. **No agent attribution.** PR/MR and issue title, body, and comment text
    MUST NOT carry agent self-attribution: a generator marker line
    (`Generated with …` prose, or a `claude.com/claude-code` /
    `claude.ai/code` link) or a `Co-Authored-By` trailer whose value names the
    model family or carries the vendor no-reply address
    (`noreply@anthropic.com`). The marker forms are defined once in
    `nils_common::agent_attribution` and shared with `semantic-commit`'s
    `claude-coauthor-trailer` / `claude-generated-marker` blocked-message rules,
    so the commit path and the provider path cannot diverge. Enforcement lives
    in the CLI rather than in an agent-harness hook, so the rule holds whether or
    not the calling runtime declares a matching hook of its own. Text *about*
    the rule is allowed: fenced
    code blocks and inline code spans are stripped before the scan, so a body
    documenting `` `Co-Authored-By: Claude ...` `` passes while a bare
    attribution line does not (commit messages get no such exemption — that
    scan is verbatim). The error `detail` enumerates each offending line and its
    fix without echoing the marker; set
    `FORGE_CLI_ALLOW_AGENT_ATTRIBUTION=1` to bypass a verified false positive.
    Enforced by `pr create`, `pr edit`, `issue create`, `issue edit`,
    `pr comment`, `issue comment`, `pr review`, `pr review-threads reply`, and
    `pr review-threads resolve`; the `issue tracker` writes inherit it from
    `issue edit` and `issue comment`.

18. **Merge freeze and merge queue (GitHub).** Right after the repository
    read, `pr merge` issues one GraphQL policy read (`ForgeMergePolicy`): the
    open issues labelled `merge-freeze`, the base branch's `mergeQueue`, and the
    PR node id, queue membership, and state. The read is repeated after
    review-convergence rechecks and before the final hold, stacked-branch, and
    review-loop tip checks preceding merge or enqueue, and the freeze gate runs
    again with the same overrides. A freeze started while the gates ran therefore
    still blocks.
    - A failed or partial read fails closed with `merge_policy_unavailable`
      (`UNAVAILABLE 69`). One case is not a failure: a host whose schema has no
      merge queue (an older GitHub Enterprise Server) reports that `mergeQueue`
      or `isInMergeQueue` does not exist. It is treated as having no queue, and
      the freeze list alone is read (`ForgeMergeFreezes`).
    - An open `merge-freeze` issue is an active freeze. The merge is refused
      with `merge_freeze_active`, whose detail names each freeze (number, title,
      author, start, URL). The freeze holder bypasses it with one
      `--allow-merge-freeze <issue>` per active freeze plus a required
      `--allow-merge-freeze-reason`; the bypass is recorded as
      `merge_freeze_override`. A freeze lives on the provider, so it applies to
      private repositories whose plan offers no branch protection or merge
      queue. `repo freeze start|end|status` manages the record; ending one that
      is not open is `merge_freeze_not_active`, and ending without `--issue`
      while several are open is `merge_freeze_ambiguous`.
    - When the base requires a merge queue, the direct merge API is not used.
      After every other gate passes, the verified head is enqueued with
      `enqueuePullRequest` and `expectedHeadOid`. Enqueue is skipped when the PR
      is already queued or already merged, so a retried merge resumes the wait
      instead of failing. The command then polls until the PR is merged,
      bounded by `--queue-timeout` (default 5700 s: the documented 90-minute
      queue check window plus a bounded five-minute polling margin). The flag
      overrides the built-in default; no environment or configuration setting
      supplies this budget. Failures:
      - `merge_queue_enqueue_rejected` (`RUNTIME 1`): the enqueue mutation
        returned GraphQL errors or no queue entry.
      - `merge_queue_dequeued` (`RUNTIME 1`): the PR was closed, or stayed open
        without a queue entry through the whole 60 s grace. The provider can
        drop the entry of a PR it merged before the PR reads as merged, so
        that reading is re-polled first; when `--queue-timeout` ends the wait
        inside the grace, the result is `merge_queue_timeout`. A PR that reads
        merged before its merge commit is reported is re-polled through the
        same grace, bounded by the timeout, then its commit is read from the
        PR view.
      - `merge_queue_checks_failed` (`RUNTIME 1`): the entry was reported
        unmergeable.
      - `merge_queue_poll_failed` (`UNAVAILABLE 69`): a poll returned GraphQL
        errors.
      - `merge_queue_timeout` (`UNAVAILABLE 69`): the observation bound was
        exceeded, not a rejection. The last poll showed a queue entry, or queue
        membership is unknown during a transition; the final merge outcome is
        unknown. Read `forge-cli pr view <id>` and `forge-cli pr checks <id>`.
        The timeout detail supplies exact commands with the same repository
        and host. Rerunning `pr merge <id>` resumes the wait.
    - The queue's configured method wins. An explicit `--method` that differs is
      refused with `merge_queue_method_mismatch` before enqueue; `pr deliver`
      without `--method` lets the queue decide. The payload sets
      `merge_queue: true`, and `deleted_branch` is false because the queue
      applies the repository's own head-branch deletion setting.
    Enforced by `pr merge` and the `pr deliver` merge step. `pr deliver` has no
    freeze bypass; a freeze holder merges with `pr merge --allow-merge-freeze`.

19. **PR/MR hold labels.** Independently of repository freezes, direct merge
    and merge-queue enqueue refuse `state::do-not-merge`, `do-not-merge`, and
    `control::hold` with `pr_hold_active` (`DATA 65`). The error names the
    matched label and requests removal by the maintainer or authorized hold
    owner after the release conditions are satisfied. A new head does not lift
    a hold. There is no command-line bypass; freeze overrides do not waive it.
    Both the initial gate and the final pre-mutation gate read current labels
    from the provider with no cache. GitHub reads every REST label page; GitLab
    reads the MR's label array. Failed, missing, or malformed reads refuse the
    operation with `pr_hold_labels_unavailable` (`UNAVAILABLE 69`). Provider
    permissions/protection remain the enforcement layer for changes racing the
    final read and mutation; this gate does not remove already queued entries.
    `[merge].hold_labels` configures additional names; global and repository
    lists are combined with the three compatibility defaults, which cannot be
    removed. The current provider base branch
    configuration is read fresh at both gates and also applies, including
    cross-repository targets; a PR head cannot remove its configured holds.
    Unavailable or malformed base policy reads fail closed. Invalid entries fail with `invalid_hold_labels_config` (`DATA 65`).
    Error details include typed `retryable`, `next_action`, and `recovery` fields;
    callers must branch on those fields and the error code, not message text.

Violations map to `DATA 65` with one of these `data.error.kind` values:

| `error.kind`                               | Triggered by rule     |
| ------------------------------------------ | --------------------- |
| `branch_name_invalid`                      | 1                     |
| `branch_kind_mismatch`                     | 1                     |
| `body_missing_summary`                     | 2                     |
| `body_missing_test_plan`                   | 2                     |
| `title_too_long`                           | 3                     |
| `dirty_worktree`                           | 4                     |
| `head_not_pushed`                          | 5                     |
| `default_branch_protected`                 | 6                     |
| `push_destination_missing`                 | 6                     |
| `push_destination_ambiguous`               | 6                     |
| `push_destination_credentials_unsupported` | 6                     |
| `push_destination_rewrite_ambiguous`       | 6                     |
| `provider_mismatch`                        | 6                     |
| `provider_unsupported`                     | 6 (`USAGE 64`)        |
| `repository_mismatch`                      | 6                     |
| `detached_head`                            | 6                     |
| `default_branch_checkout`                  | 6                     |
| `head_not_checked_out`                     | 6                     |
| `expected_base_mismatch`                   | 6                     |
| `expected_base_missing`                    | 6                     |
| `expected_base_not_ancestor`               | 6                     |
| `direct_commit_count_invalid`              | 6                     |
| `commit_signature_unverified`              | 6                     |
| `reason_file_unreadable`                   | 6                     |
| `reason_invalid`                           | 6                     |
| `object_id_invalid`                        | 6                     |
| `remote_default_lookup_failed`             | 6 (`UNAVAILABLE 69`)  |
| `remote_default_branch_missing`            | 6                     |
| `git_timeout`                              | 6 (`UNAVAILABLE 69`)  |
| `git_output_limit`                         | 6 (`UNAVAILABLE 69`)  |
| `backend_timeout`                          | 6 (`UNAVAILABLE 69`)  |
| `backend_output_limit`                     | 6 (`UNAVAILABLE 69`)  |
| `default_push_rejected`                    | 6 (`RUNTIME 1`)       |
| `default_push_verification_failed`         | 6 (`RUNTIME 1`)       |
| `software_error`                           | 6 (`SOFTWARE 70`)     |
| `draft_merge_refused`                      | 7                     |
| `checks_pending`                           | 8                     |
| `checks_failed`                            | 8 (`RUNTIME 1`)       |
| `checks_not_registered`                    | 8                     |
| `merge_method_unsupported`                 | 9                     |
| `branch_dependencies_unavailable`          | 20 (`UNAVAILABLE 69`) |
| `stacked_branch_auto_delete`               | 20 (`DATA 65`)        |
| `keep_branch_conflict`                     | 10                    |
| `local_path_present`                       | 11                    |
| `agent_attribution_present`                | 17                    |
| `language_mismatch`                        | `DATA 65`             |
| `private_terms_present`                    | `DATA 65`             |
| `private_terms_config_invalid`             | `DATA 65`             |
| `pr_hold_active`                           | 19                    |
| `invalid_hold_labels_config`               | 19                    |
| `pr_hold_labels_unavailable`               | 19 (`UNAVAILABLE 69`) |
| `merge_freeze_active`                      | 18                    |
| `merge_freeze_not_active`                  | 18                    |
| `merge_freeze_ambiguous`                   | 18                    |
| `merge_queue_method_mismatch`              | 18                    |
| `merge_policy_unavailable`                 | 18 (`UNAVAILABLE 69`) |
| `merge_queue_enqueue_rejected`             | 18 (`RUNTIME 1`)      |
| `merge_queue_dequeued`                     | 18 (`RUNTIME 1`)      |
| `merge_queue_checks_failed`                | 18 (`RUNTIME 1`)      |
| `merge_queue_poll_failed`                  | 18 (`UNAVAILABLE 69`) |
| `merge_queue_timeout`                      | 18 (`UNAVAILABLE 69`) |
| `review_changes_requested`                 | 12                    |
| `review_convergence_head_missing`          | 12                    |
| `review_convergence_head_changed`          | 12                    |
| `review_convergence_activity_changed`      | 12                    |
| `review_snapshot_incomplete`               | 12, 16                |
| `invalid_review_convergence_config`        | 12                    |
| `unresolved_review_threads`                | 13                    |
| `unchecked_task_items`                     | 14                    |
| `review_thread_pr_mismatch`                | 15                    |
| `pending_review_not_found`                 | 16                    |
| `pending_review_author_mismatch`           | 16                    |
| `pending_review_not_deletable`             | 16                    |
| `pending_review_head_mismatch`             | 16                    |
| `pending_review_commit_mismatch`           | 16                    |
| `pending_review_body_mismatch`             | 16                    |
| `pending_review_body_too_large`            | 16                    |
| `pending_review_pr_mismatch`               | 16                    |
| `pending_review_inline_comments_present`   | 16                    |
| `pending_review_lease_busy`                | 16 (`UNAVAILABLE 69`) |
| `pending_review_lease_unsafe`              | 16                    |
| `pending_review_reconciliation_failed`     | 16                    |

## Activity output contract

`activity` is read-only and reports recent activity through the same workspace
envelope used by the parity ops. Personal commands remain GitHub-only in v1;
`activity feed` is repo/project-scoped and supports GitHub and GitLab. Local
providers return `provider_unsupported`.

- `activity commits` emits `cli.forge-cli.activity.commits.v1` with
  `data.provider`, `data.host`, `data.user`, `data.since`, `data.limit`,
  `data.item_count`, `data.limited`, and normalized `data.items[]`.
- Commit items include `repo`, `sha`, `url`, `message`, `authored_at`,
  `committed_at`, `author_name`, and `author_email`.
- `activity events` emits `cli.forge-cli.activity.events.v1` with
  `data.provider`, `data.host`, `data.user`, `data.public_only`,
  `data.limit`, `data.item_count`, `data.limited`, and normalized
  `data.items[]`.
- Event items include `id`, `event_type`, `repo`, `actor`, `public`,
  `created_at`, `summary`, and `url`.
- `activity feed` emits `cli.forge-cli.activity.feed.v1` with
  `data.provider`, `data.host`, `data.repo`, `data.since`, `data.limit`,
  `data.item_count`, `data.limited`, and normalized `data.items[]`.
- Feed items include `id`, `external_id`, `provider_event_type`, `kind`,
  `action`, `repo`, `target_kind`, `target_ref`, `target_iid`, `title`, `url`,
  `actor`, `occurred_at`, `summary`, and `details`.
- Feed `kind` and `action` are open vocabulary. Consumers may group common
  values such as `commit` / `committed`, `branch` / `pushed`, and
  `change_request` / `merged`, but unknown provider events stay represented
  instead of being rejected. The provider-native event name is retained in
  `provider_event_type`; provider-specific fields such as refs, commit ranges,
  and GitLab target types live under `details`.
- `activity summary` emits `cli.forge-cli.activity.summary.v1` with
  `data.provider`, `data.host`, `data.user`, `data.since`, `data.limit`,
  `data.total_commit_contributions`, `data.repository_count`,
  `data.limited`, and normalized `data.repositories[]`.
- Summary repository rows include `repo`, `commit_contributions`, and
  `latest_commit_at`.
- `limited=true` means the returned row count reached the requested bound, so
  more provider-side rows may exist.

## Search output contract

`search` is read-only and runs free-text / reverse-reference queries the
structured `issue list` / `pr list` filters cannot express. It delegates to the
provider's search primitives and builds no index. GitHub is the v1 target;
GitLab and Local return a structured `provider_unsupported` error (search is
GitHub-only in v1), never a silent empty result.

Role split (documented in `forge-cli search --help`): `issue list` / `pr list`
filter by structured fields within one repo, `inbox` is the personal cross-repo
work queue, and `search` is full-text and reverse-reference query.

Unqualified queries and `refs-to` use `--repo owner/name` or the detected forge
remote. When no explicit `--repo` is provided, `issues`, `prs`, and `completions` queries with
`org:`, `user:`, or `repo:` qualifiers keep their query scope and omit the
implicit repository filter. Under managed identity they resolve the principal
against its sole distinct profile; ambiguity fails before credential probes.
An explicit `--repo` always keeps normal repository identity rules. Issues, PRs,
and reverse-reference results use the shared normalized
`SearchItem`: `kind` (`issue` | `pr`), `number`, `url`, `title`, `state`,
`repo`, `updated_at`, `labels` (names), and `matched_field` (best-effort; `null` when the provider does not
report which field matched, which the GitHub path never does).

- `search issues <query>` emits `cli.forge-cli.search.issues.v1` and
  `search prs <query>` emits `cli.forge-cli.search.prs.v1`, each with
  `data.provider`, `data.host`, `data.repo`, `data.query`, `data.match_fields`,
  `data.limit`, `data.item_count`, `data.limited`, and normalized `data.items[]`.
  Query-scoped searches have `data.repo=""`; each item retains its repository.
  They run `gh search <issues|prs> <keywords...> [--repo <slug>] --match <fields>
  --limit <n> --json …`. The `--repo` value is always the raw `owner/name`
  slug; the resolved authority is selected separately through the call-local
  `GH_HOST` binding. `--match` defaults to `title,body,comments` and is
  narrowable. A body-only hit the structured `issue list` cannot surface is
  returned; an empty result is a well-formed empty envelope.

  Structured query qualifiers are separate backend keywords, preserving quoted values; empty
  queries and unfinished quotes/escapes fail as `query_invalid`.

- `search completions <query> --kind issue|pr --since <timestamp> --until <timestamp>`
  emits `cli.forge-cli.search.completions.v1` through paginated GraphQL reads.
  It exports canonical closed-issue/merged-PR facts with exact half-open
  completion windows and explicit search/nested coverage. Partial reads retain
  facts and exit zero; consumers inspect coverage before declaring completion.
  See [Completion search v1](search-completions-v1.md) for the stable fields,
  nullable facts, ceilings, continuation fragments, and neutral example.

- `search refs-to <ref>` emits `cli.forge-cli.search.refs-to.v1` with
  `data.provider`, `data.host`, `data.repo`, `data.reference_number`,
  `data.limit`, `data.item_count`, `data.limited`, and normalized
  `data.items[]`. `<ref>` parses as a GitHub URL, `owner/name#number`, or
  `#number` / `number` (repo from context); an unparseable ref is
  `DATA 65` with `error.kind=ref_invalid`. It runs `gh api graphql` over the
  target's `CROSS_REFERENCED_EVENT` timeline items and normalizes the
  referencing issues / PRs into `SearchItem`s. It paginates to completion unless
  `--limit` bounds the scanned events; `data.limit` is zero when unbounded.
  If 100 pages do not exhaust the timeline, it returns an error without partial results.

- All three render the exact backend argv under `--dry-run` (`data.plan`),
  and honor `--format json`. Issue and PR search set `limited=true` when the
  returned row count reaches the requested bound; reverse references set it
  when the explicit bound leaves events unread.

## Inbox output contract

`inbox` is read-only and aggregates personal work discovery across selected
providers:

- `inbox list` emits `cli.forge-cli.inbox.list.v1` with
  `data.providers[]`, `data.limit`, and normalized `data.items[]`.
- `inbox status` emits `cli.forge-cli.inbox.status.v1` with bounded count rows
  grouped by provider, host, kind, and reason. Counts are bounded by the
  effective query limit, not guaranteed global totals.
- `inbox next` emits `cli.forge-cli.inbox.next.v1` with ranked candidates;
  review-requested work ranks ahead of assigned, todo, authored, and broad
  involved work.
- Every item includes `provider`, `host`, `kind`, `reasons`, `repo`, `number`,
  `title`, `url`, `updated_at`, `author`, and `source`.
- `reasons` is a deterministic de-duplicated array. Allowed v1 values are
  `review`, `assigned`, `todo`, `authored`, and `involved`.
- Partial provider success exits `SUCCESS 0`: successful provider items remain
  in `data.items[]`, failed providers are represented in
  `data.providers[].error`, and top-level `warnings[]` carries string warnings under the shared
  workspace envelope contract.
- With `--strict-providers`, any selected provider failure exits `RUNTIME 1`
  with `error.code=provider_failed`; `error.details.providers[]` preserves the
  same provider rows that a non-strict success envelope would have emitted.
- If every selected provider fails, `inbox` exits non-zero through the normal
  `cli_contract` failure envelope with `error.details.providers[]` instead of
  returning an empty successful inbox.
- GitLab VPN readiness failures use `vpn_unavailable` when the configured probe
  failed and `vpn_probe_dependency_missing` when an optional probe dependency,
  such as the `openvpn` CLI, is missing. GitLab backend subprocess timeouts use
  `backend_timeout`.
- Cached fallback items include a `stale` object with `reason`,
  `cached_at_unix`, and `age_seconds`; the provider row remains `ok=false` and
  carries `cache.used=true` so stale data never masquerades as live success.
- GitLab rows come from host-aware `glab api --hostname <host>` calls. The user
  id and username are discovered with `glab api user --hostname <host>` for the
  current invocation and are not persisted. The identity lookup is skipped when
  no remaining query family needs it (for example `--kind assigned --kind
  todo`, or `--item-type issue` paired with reasons that drop the
  identity-dependent families).
- Selected provider adapters and independent query families within a provider
  run concurrently. The output contract — provider order, deduplicated items,
  warnings, and partial/all-failure exit behavior — is deterministic and
  independent of thread completion order. Live wall-clock latency depends on
  `gh`/`glab` and remote API responsiveness and is not asserted in CI.

## CLI output contract conformance

`forge-cli` follows
[`cli-output-contract-v1`](../../../../docs/specs/cli-output-contract-v1.md)
without exception:

- Canonical flag is `--format text|json`. No `--json` boolean alias
  is introduced (new binary, no migration debt).
- Envelope: `{schema_version, ok, data, warnings}`. Snake_case
  throughout. `data` omitted when no payload. `warnings` omitted when
  empty.
- Schema version literals follow `cli.forge-cli.<command>.v1`. Macro
  steps embed their own atom schema versions inside `data.steps[].
  payload.schema_version`.
- Parse / unknown-subcommand errors go through
  `nils_common::cli_contract::emit_parse_error` so `--format json`
  works at the parse-error layer too.
- Sensitive data: backend stderr is captured and tail-trimmed to 2 KiB
  before being placed under `data.error.detail`. Token-shaped strings
  (`gh[ps]_*`, `glpat-*`, `ghr_*`, `gho_*`) are redacted before
  rendering. URLs are kept as-is — they are not secrets and the user
  wants click-through.

## Exit code map

`forge-cli` uses only the six BSD sysexits-aligned constants from
`nils_common::cli_contract::exit`. Discriminators go in
`data.error.kind`, not in numeric exit codes.

| Constant      | Value | `forge-cli` triggers                                                                                                                                                                                                                                                                                         |
| ------------- | ----- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `SUCCESS`     | `0`   | Op completed; required state achieved.                                                                                                                                                                                                                                                                       |
| `RUNTIME`     | `1`   | Remote semantic failure: required checks failed, merge conflict, draft already ready.                                                                                                                                                                                                                        |
| `USAGE`       | `64`  | Bad CLI syntax, unknown subcommand, unsupported provider.                                                                                                                                                                                                                                                    |
| `DATA`        | `65`  | Lock-down policy violation (any rule above); body parse failure; invalid VPN config.                                                                                                                                                                                                                         |
| `UNAVAILABLE` | `69`  | `gh`/`glab` missing, auth required, remote 5xx/network error, wait-checks expiry when checks were seen but did not finish (an expiry with none ever reported is `DATA 65` / `checks_not_registered`), review-convergence timeout, GitLab VPN probe failure, backend timeout or backend output-limit failure. |
| `SOFTWARE`    | `70`  | Internal invariant violation (backend JSON did not match expected shape).                                                                                                                                                                                                                                    |

`repo settings diff` additionally exits `10` when it finds drift (also for
`--org`), so callers can tell drift from a failed read, which is `RUNTIME 1`
or another listed code. `repo settings diff --help` lists it under
`EXIT CODES`.

For GitHub repository writes, an initial 404 means `repo_not_found` (65).
After a successful read, a write 404 points to missing admin rights.
`repo settings apply` reports `repo_settings_forbidden` (1) on the first
write. Archive, unarchive and delete report `repo_archive_forbidden`,
`repo_unarchive_forbidden` and `repo_delete_forbidden` (65). A 404 on the
verification read after an accepted delete confirms the repository is gone.

GitHub identity verification reports `github_rate_limited` with exit `69` when
an exhausted primary or secondary rate limit is identified. The message names
the selected login and the reset time from the response, or states that the
reset time is unknown when the response supplies no usable reset or retry time.
HTTP 401 and identity mismatches retain their existing `65` errors.

Callers (agent-runtime-kit skills, CI scripts) MUST branch on `error.kind`
when finer granularity is needed. Numeric exit codes alone are
intentionally not enough to distinguish "branch name invalid" from
"missing Test plan section" — both are `DATA 65` because both are
"the input did not meet the documented contract". The discriminator
is in the envelope, where consumers parse it deliberately.

## Configuration

Per-repo overrides live in `.forge-cli.toml` at the repo root:

```toml
[merge]
method = "squash"            # squash | merge | rebase
delete_branch = true
hold_labels = []           # additional names; compatibility defaults always apply

[body]
summary_heading = "## Summary"
test_plan_heading = "## Test plan"

[branch]
feature_prefix = "feat/"
bug_prefix = "fix/"

[checks]
timeout = "30m"
interval = "20s"
required_only = true
# required = ["build", "lint"]  # Optional GitHub merge requirements (rule 8)
none = false                          # true: this repo configures no CI; a
none_reason = "<why no CI is needed>" # head with no checks may pass (needs
                                      # a non-empty none_reason)

[inbox]
gitlab_vpn = "off"                    # off | optional | required
gitlab_vpn_check = "tcp:gitlab.example.com:443"
gitlab_vpn_check_timeout = "2s"
gitlab_openvpn_profile = "<local-openvpn-profile>"
provider_timeout = "20s"
strict_providers = false
cache_fallback = false
cache_max_age = "30m"
no_cache = false

[test_first]
require = false                       # opt in to verified evidence for selected kinds
require_kinds = ["feature", "bug"]     # compatibility default; whole-list override

[review_convergence]
require = false                       # compatibility default
quiet_period = "2m"                  # after relevant activity is observed
timeout = "20m"                      # bounds an active convergence wait

[[review_convergence.bots]]
login = "example-review-bot"
mode = "observed"                    # absence never waits or fails

[review_handoff]
supervisors = ["sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
stale_after = "2h"                   # default minimum coordinator inactivity
```

### `forge-cli config check`

Run this read-only command offline from the checkout. It checks the nearest
`.forge-cli.toml` from the current directory up to the Git root, without
loading global settings or contacting a provider. Outside Git it checks the
current directory only. It prints every parser warning. An unknown key alone
succeeds. A missing file also succeeds and reports that no file was found.
Any `invalid-config-value:` warning, including read and TOML parse errors,
returns exit 65 (`invalid_config_value`).

With `--format json`, the `cli.forge-cli.config.check.v1` envelope reports
`data.found` on success and includes top-level `warnings` whenever present.

### Global config layer

The same schema may live in a user-global file at
`${XDG_CONFIG_HOME:-$HOME/.config}/forge-cli/config.toml`. It supplies defaults
beneath the per-repo `.forge-cli.toml`, so a setting (e.g. `[test_first]
require = true` or `[merge] method = "rebase"`) applies across every repo
without duplicating it into each checkout. A missing global file is not an
error.

The global layer feeds the sections forge-cli actually consumes from
config today — `[merge]`, `[inbox]`, `[test_first]`,
`[review_convergence]`, `[body]`, plus `[checks].none` / `none_reason`.
Repository `[body]` values override global defaults field by field, so either
heading can be configured independently. GitHub merge reads `[checks].required`
only from the provider base as described in rule 8. The remaining `[checks]` keys and the
`[branch]` keys are parsed (and validated) for forward-compatibility but are
not yet wired into the corresponding command paths at either layer, so values
placed there are accepted but currently inert.

Resolution order for any setting: explicit flag > repo `.forge-cli.toml` >
global `config.toml` > spec default. Inbox env vars sit between explicit flags
and `.forge-cli.toml`. Unknown keys produce a `warnings[]` entry, not an
error — forward-compatibility for v2 fields.

Review convergence has one safety-preserving exception: once global
`[review_convergence].require = true`, repo config may add bots, lengthen the
global/default quiet period, or override the failure timeout, but cannot disable
the gate, remove global bots, or shorten the quiet period. The explicit
`--review-convergence=false` flag remains the intentional per-invocation
override.

`[checks].none` follows the same rule: `pr wait-checks`, `pr merge`, and
`pr deliver` treat `none = true` (with a non-empty `none_reason`) as
`--allow-no-checks`, and a global `none = false` requires checks everywhere —
repo config cannot flip it to `true`. Because the setting loosens a
fail-closed gate, `pr merge` and `pr deliver` read the repo layer from the
`.forge-cli.toml` committed on the PR base branch
(`refs/remotes/<remote>/<base>`) rather than the working tree, which may be the
unmerged PR head; a repository opts out by landing the declaration first.
The declaration also applies only to its own repository: when `--repo` names a
repository other than the checkout's `--remote`, it is ignored.
`pr wait-checks` gates nothing (merge re-checks rule 8) and reads the working
tree. `none = true` without a reason is ignored and the fail-closed default
stays in force. The explicit `--allow-no-checks` flag remains the
per-invocation override.

### `[test_first]` — test-first evidence gate

`require` defaults to `false`; the gate is off unless a repo or the global
config opts in. When it resolves `true`, `pr create` and `pr deliver` (both the
create and adopt paths, and the `--dry-run` preflight) require
`--test-first-evidence <dir>` for kinds selected by `require_kinds`. If omitted,
`require_kinds` defaults to `["feature", "bug"]`. Set
`require_kinds = ["bug"]` to require evidence only for bug PRs. The list accepts `feature`, `bug`, `docs`, `chore`,
`ci`, `refactor`, and `test`; unselected kinds are exempt. An empty list selects
no kinds. Setting the list alone does not enable the gate: `require` must still
resolve `true`.

When either `bug` or `test` is selected, a non-empty `--kind test` diff
requires the usual testable record unless it qualifies as additive coverage.
Eligible source paths are under the root `test/`, `tests/`, and `__tests__/`
directories or the Cargo workspace layout `crates/<crate>/tests/`. New files
must contain recognized test cases. Existing files may gain standalone
single-line assertions or self-contained test bodies. The gate recognizes
Rust `#[test]` functions, Go test functions, Java `@Test` methods, and
JavaScript and TypeScript `test` / `it` block callbacks in existing files.
Python tests can be appended as complete top-level definitions with new
names. Fixture directories, non-test paths, removed lines, file mode changes,
and test-change detector findings require evidence.

Repositories can extend the dedicated source directories with
`[test_first].test_paths` in the root `.forge-cli.toml` on the target base.

```toml
[test_first]
test_paths = ["scripts/test/", "packages/*/test/"]
```

Each entry is a normalized repository-relative directory ending in `/`. A
`*` matches one directory component. Each entry needs a literal component.
A malformed list grants no additional scopes, and missing-evidence refusals
name the invalid setting. Land the declaration on the target base before
opening a PR that uses it. It applies alongside the built-in scopes and uses
the same additive-coverage checks.

A **test-only addition** covers behavior that already passes on the base.
Include the passing base test command, the command that runs the new case
against unchanged behavior, and the temporary mutation that makes the new case's
expected assertion fail in `## Test plan`. Keep the mutation outside the
submitted diff. Pure additions qualify for the exemption from product-behavior
evidence.

Fixture wiring can support new coverage in an existing JavaScript or TypeScript
test in a declared scope through GitHub designated review. The gate requires
complete insertions, new assertions, and a clean detector result. Changes such
as early exits, early returns, exclusive tests, assertion reassignment, and
duplicate fixture properties require the usual evidence record. Include this
section in the PR body for eligible fixture wiring:

```markdown
## Test-only evidence

- Base command `node --test scripts/test/example.test.js` passed on the base.
- Added coverage command `node --test scripts/test/example.test.js` passed with the new assertions.
- Mutation command `node --test scripts/test/example.test.js` failed the new assertion after changing the sample response to zero.
```

The designated reviewer owns verification of the fixture wiring's effect on
existing assertions and independently reproduces the three runs. The handoff
check requires the review report to include the preview's `Test changes confirmed`
and `Test-only evidence reproduced` lines. Both bind the exact head, base,
comparison, test declarations, and evidence text. With JSON preview, use the
reported `digest` for both lines. This review costs less to maintain than
static analysis of fixture behavior for each framework. Comparisons that fail
the additive checks follow the usual evidence gate. A test race fix is
**A, red first**.

A new assertion in `tests/calculation.rs` for an already-correct result
qualifies. Adding a guard around an existing assertion requires evidence,
even if the same file also gains an assertion.
Changing an existing wait in that test to fix a flake or correcting its input
fixture requires bug-fix evidence even when the detector reports no findings.
Use `--kind bug` for known test repairs, including repairs made by insertion,
and record a meaningful failure or an explicit waiver when red is impractical.

Create and deliver inspect the three-dot diff against a freshly fetched target
base. A failed fetch returns `test_changes_fetch_failed`. A tests-only admission
binds the inspected head through provider read-back and the deliver lifecycle.
The provider-backed test-changes preview remains authoritative for review.

Every `--kind test` body needs a non-empty `## Test changes` section. Use
`None.` when there are no findings and list the added coverage in the ordinary
`## Test plan`. Findings need the standard [declaration
rows](test-change-admission-v1.md#author-declarations-and-intentional-change-allowlist).
The usual validation and required CI checks still apply.

The repository list replaces the global list in full, including an explicit
empty list; an omitted list inherits the global setting. A non-array, non-string
member, or unknown kind records an internal parser warning and ignores the
entire list when resolving the inherited/default selection. These parser warnings
are not emitted in command envelopes.

When `require` resolves `true`, any invalid `require_kinds` list in either layer
blocks create (including dry-run) and adopted delivery with
`invalid_test_first_config` (exit `DATA`). Deliver dry-run instead reports a failed
`test_first` preflight verdict with the same code, preserving its preview format.
The error names `test_first.require_kinds` and the accepted values so a typo cannot
silently weaken an enabled gate. When `require` resolves `false`, the gate remains
disabled.
The missing-evidence error names the selected `--kind` and directs the caller to
`--test-first-evidence <dir>`.

The directory must hold a verified v2 `test-first-evidence` record with a testable classification,
an actual changed/added/removed behavior, an affected-test decision, scoped
passing validation, and a residual-gap declaration.

- **A (bug or regression fix, boundary contract, security)** requires a
  meaningful red first from the expected assertion or an explicit waiver.
  Compile errors, missing symbols, and timeouts are refused as red evidence.
- **B (feature)** authors write acceptance criteria first and run stable-interface
  tests before merge. For `--kind feature` with a `feature` record, the gate
  checks the declared changed, added, or removed behavior, the test impact or
  reason for no existing tests, passing focused validation, and the bound delivery
  head. Review covers the order of the work and what the tests exercise.
  A red record or waiver is optional.
- **C (docs, config, generated output, small UI tweak, spike)** requires
  repository checks only and no record under the default kind selection.

The record must bind an immutable repository and pre-edit baseline plus a
latest delivery head/tree/diff attestation matching
the explicitly selected delivery ref. Create and adopt compare that attested
head with the provider's immutable PR/MR head OID; deliver re-fetches it after
checks and after ready, and merge uses the same OID as a compare-and-swap
condition. Amend, rebase, or post-check push operations invalidate the latest
delivery attestation until `test-first-evidence bind-delivery` appends a new
attempt; the baseline is never replaced. Record v1 remains readable but cannot
satisfy this gate. Failures surface as `test_first_evidence_required`, `test_first_evidence_v1`,
`test_first_evidence_classification`, `test_first_evidence_incomplete`,
`test_first_evidence_unbound`, `test_first_evidence_subject_mismatch`,
`test_first_evidence_provider_head_unavailable`,
`test_first_evidence_provider_head_mismatch`, or
`test_first_evidence_unreadable` (exit `DATA`).

A failed final attempt from another command remains blocking after a canonical
PASS until explicitly dispositioned with `test-first-evidence resolve-final`.
The refusal names the command and required flags. The original FAIL remains in
the record; create includes final attempt history and disposition in the PR body.
See [failed final validation resolution](../../../agent-workflow-primitives/docs/specs/failed-final-validation-resolution-v1.md)
for reference validation and investigation requirements.

`pr create --supersedes <old-pr>` (with `--test-first-evidence` pointing at that
PR's record) replaces a fresh record when the new head differs from the old PR's
head only by merges of the default branch. The record is verified against the
old PR's provider head; the new head must contain it, add only merge commits or
commits already on `refs/remotes/<remote>/<base>`, and keep the branch's patch
against the default branch unchanged. The body gains `Supersedes #<old-pr>`.
Refusals: `supersede_source_changed`, `supersede_old_pr_unusable` (merged or no
head), `supersede_unverifiable` (git could not answer), and
`supersedes_not_applicable` (kind not covered by the gate). Fetch the default
branch first so the remote-tracking ref is current.

### `[review_convergence]` — observed native review gate

`require` defaults to `false`, `quiet_period` to `2m`, and `timeout` to `20m`.
`quiet_period` is limited to `1h`; `timeout` is limited to `24h`. Invalid
or arithmetically overflowing values are warnings while the feature is
disabled, but fail an enabled merge
with `invalid_review_convergence_config` instead of silently falling back.
Normally `bots` is a whole-list override: a repo list replaces the global list.
When global `require = true`, repo bots are unioned with global bots as part of
the safety exception above. The v1 `observed` mode is intentionally
absence-tolerant. If no configured bot review exists against the current head,
merge continues immediately and `missing_reviewers` remains empty. If relevant
activity exists, each new native review resets the quiet window. The active
wait polls no more often than every 10 seconds. Timeout anywhere in that
end-to-end wait returns `review_convergence_timeout` (`UNAVAILABLE 69`). Timed
backend subprocesses retain at most 8 MiB per output stream; overflow kills the
process group and returns `backend_output_limit` (`UNAVAILABLE 69`).

The positive flag form `--review-convergence` enables the resolved policy for
one `pr merge` or `pr deliver`; `--review-convergence=false` explicitly
disables a repo/global opt-in. Precedence is explicit flag > repo config >
global config > default, subject to the enabled-global safety exception.
Disabling this feature never disables the existing unresolved-thread gate.
`pr close` has no convergence flag and remains unchanged.

### `[language_check]` — user language policy

Only `${XDG_CONFIG_HOME:-$HOME/.config}/forge-cli/config.toml` supplies this
policy. A repository cannot enable it or change a user rule. The defaults
are `enabled = false` and `default = "any"`.

```toml
[language_check]
enabled = true
default = "any"

[[language_check.rules]]
match = "example/*"
language = "en"

[[language_check.rules]]
match = "example/docs"
language = "zh-Hant"
```

An exact repository name (or local store slug) wins over an owner wildcard,
then the default applies. The first rule wins within a specificity level.
An explicit `any` removes the restriction. Invalid rules produce warnings
and are skipped.

The local scanner evaluates each field separately. It skips Markdown lines
starting with `>` after whitespace and matching backtick or tilde fences
including their contents. Inline code counts. The `en` policy flags Han,
Hiragana, Katakana and Hangul. For `zh-Hant`, Han must account for more than
half of alphabetic characters. A field with no eligible letters passes.
This heuristic cannot distinguish Traditional and Simplified Chinese.
The scanner reports the first conflicting line using one-based source lines.

#### Provider-write enforcement

With the policy enabled and a restricting rule selected for the resolved
destination repository (including `--repo`), `issue create|edit|comment`,
`pr create|edit|comment` and `pr review` check the authored title and body.
`pr review` checks the summary and every `--thread-file` body together. The
check runs before any provider call, including the base-branch lookup of
`pr create`. Bodyless approvals, label-only edits and metadata-only
breadcrumbs carry no authored prose and are unchanged.

A mismatch exits `DATA 65` with `error.code = language_mismatch`. The details
name the repository, the matched rule, the expected language, the field, the
one-based line, a bounded redacted excerpt and the fix, which includes
`pass --allow-language-mismatch "<reason>" if the other language is
intentional (i18n, quoted text)`.

`--allow-language-mismatch "<reason>"` lets that one invocation through. This
is a normal path, not a failure: output is the ordinary success envelope plus
the warning `language_mismatch_allowed: <reason>`, and the private identity
audit gets one `language_mismatch_bypass` record. The reason never reaches the
provider and is not counted as a call or a refusal. A blank, oversized or
credential-shaped reason is rejected. Other guards still apply.

### `[private_terms]` — private names in public repositories

Only `${XDG_CONFIG_HOME:-$HOME/.config}/forge-cli/config.toml` supplies this
policy. A repository cannot set, extend or clear it, and forge-cli ships no
terms of its own. A missing file or a valid file without the section leaves
the check off.

```toml
[private_terms]
terms = ["host-a", "tail-example.ts.net", "Example Family", "example-private/notes"]
private_repos = ["example-private/*", "example/internal"]
private_hosts = ["gitlab.example.com"]
```

`private_repos` takes `owner/repo` or `owner/*` on any host. `private_hosts`
takes exact host names and covers every repository there, for example on a
company GitLab. Every other repository counts as public, including one that
cannot be resolved, so a missing entry refuses a write instead of leaking a
name. The local provider publishes nothing and is not checked. forge-cli does
not ask the provider for the visibility: the check runs before any provider
call.

A term matches as a whole name in any letter case: `host-a` matches `HOST-A`
and `ssh host-a.example`, but not `ghost-a`. Code blocks, quotes and links
count, because they are published too. Whitespace within a term matches a run
of whitespace that can include one line break. A blank line breaks the match.
The reported line is where the name starts.

These commands check their authored text: `issue create|edit|comment|comment-edit`,
`comment edit`, `pr create|deliver|edit|comment|comment-edit`, `pr review`
(summary, lens names and `--thread-file` bodies), `pr review edit` and
`pr review-threads reply|resolve`. `pr deliver` checks `--title` and the body
even when it then adopts an open PR.

A match exits `DATA 65` with `error.code = private_terms_present`. The message
and `details.matches` list every matched field, one-based line and term.
`--allow-private-terms "<reason>"` lets that one invocation through after a
false positive. It prints `warning: private_terms_allowed: <reason>` on stderr
and adds one `private_terms_bypass` record with the matched terms to the
private identity audit. The reason never reaches the provider; a blank,
oversized or credential-shaped reason is rejected.

An unreadable global file, invalid TOML anywhere in it, or an invalid section
(such as a misspelled key or a blank term) stops the listed writes with
`private_terms_config_invalid`. The override cannot bypass this error.

### `[review_handoff]` — retired coordinator takeover

Read `.forge-cli.toml` at the exact provider base; require the selected remote host/repository
and base-ref commit to match, and reject invalid explicit `stale_after`.
`supervisors` is an empty-by-default allow-list of `sha256:` digests for
canonical agent-session UUIDs or `role:<attested-role>` entries. Role entries
match the authenticated broker binding's `attested_role`. Ordinary launch
roles and board labels confer no role authority. Each replacement supervisor
needs its own trusted operator `--attest-role` launch or
[attested Console root](../../../agent-session/docs/specs/console-attested-create-v1.md).
Managed children cannot inherit or self-assign this provenance. Digest-only
policies need no migration and require no role binding.

Each selector must match exactly. A digest has 64 lowercase hexadecimal
digits after `sha256:`. A role uses the broker's bounded identifier rules.
The parser keeps distinct valid entries, without trimming or changing case.
Malformed entries grant no authority. Each warning begins with
`invalid-config-value:review_handoff.supervisors.<index>` (zero-based).
It reports only the prefix (`role:`, `sha256:` or `unknown`) and total byte
length for strings, or `not_a_string` for other entries.

An absent or empty list authorizes nobody. A non-array value or a list with
no valid entries also authorizes nobody and recovery reports invalid selectors.
When a mixed list fails to match, recovery names the ignored indexes.
No other configuration layer can supply a supervisor.

`stale_after` defaults to `2h` (range `60s` to
`30d`). Takeover requires `--reason coordinator-retired` and a fresh board
proving the coordinator stopped or deleted on one host, with terminal activity
older than the threshold. Missing, unreadable, recent, or ambiguous proof
refuses takeover. The ledger records proof and supervisor digests while
preserving history and incrementing the assignment generation. Role takeover
also retains the attested role and a digest of the complete authenticated
session/incarnation binding; the CLI reauthenticates it before ledger append.
See the [recovery runbook](../runbooks/retired-coordinator-recovery.md).
For `pr merge --dry-run` and the merge-capable `pr deliver --dry-run`, the
resolved policy is additive output under `data.review_convergence`; the same
GitHub-only provider check runs before the dry/live split.

Environment variables (read once at startup, all optional):

- `FORGE_CLI_GH_BIN` — override `gh` discovery path (testing).
- `FORGE_CLI_GLAB_BIN` — override `glab` discovery path (testing).
- `FORGE_CLI_INBOX_GITLAB_HOST` — default GitLab host for inbox commands.
- `FORGE_CLI_INBOX_GITLAB_VPN`,
  `FORGE_CLI_INBOX_GITLAB_VPN_CHECK`,
  `FORGE_CLI_INBOX_GITLAB_VPN_CHECK_TIMEOUT`, and
  `FORGE_CLI_INBOX_GITLAB_OPENVPN_PROFILE` — local GitLab VPN readiness
  settings. Profile values are input-only and redacted from output.
- `FORGE_CLI_INBOX_PROVIDER_TIMEOUT`,
  `FORGE_CLI_INBOX_STRICT_PROVIDERS`,
  `FORGE_CLI_INBOX_CACHE_FALLBACK`,
  `FORGE_CLI_INBOX_CACHE_MAX_AGE`, `FORGE_CLI_INBOX_NO_CACHE`, and
  `FORGE_CLI_INBOX_CACHE_DIR` — inbox timeout/cache controls.
- `FORGE_CLI_DEFAULT_PROVIDER` — fallback provider when remote URL
  doesn't auto-detect.
- `FORGE_CLI_RATE_LIMIT_GATE` — set to `off`/`0`/`false`/`no` to disable the
  GraphQL rate-limit gate (default enabled).
- `FORGE_CLI_RATE_LIMIT_MIN_REMAINING` — GraphQL budget headroom below which the
  gate waits before a GraphQL-backed call (default `50`).
- `FORGE_CLI_RATE_LIMIT_MAX_WAIT_SECS` — upper bound on the gate's wait for the
  GraphQL budget to recover, per gated attempt (default `120`).
- `FORGE_CLI_RATE_LIMIT_POLL_SECS` — re-probe interval while the GraphQL budget
  is below the threshold (default `15`, minimum `1`).

## GraphQL rate-limit gate

GitHub meters the GraphQL API on a budget separate from REST/core, so the
shared GraphQL budget can be drained by other consumers while REST/core still
has thousands of requests remaining. A subsequent GraphQL-backed call then
fails — historically surfacing as a misleading "not available"/not-found error
that risks a wrong conclusion (sympoies/nils-cli#1051).

Two mechanisms harden this:

- Backend stderr that reports an exhausted rate limit is classified as an
  explicit `backend_rate_limited` error (`UNAVAILABLE 69`) rather than a generic
  `backend_error`, so throttling is never mistaken for a missing resource.
- Every op builds its live backend runner through a single `default_runner()`
  factory rather than a bare process runner, so all GraphQL-backed calls — not
  just the PR-lifecycle ops — preflight the FREE `gh api rate_limit` endpoint
  (which consumes no quota) and wait, bounded by
  `FORGE_CLI_RATE_LIMIT_MAX_WAIT_SECS`, for `resources.graphql.remaining` to
  recover before issuing the call; a `backend_rate_limited` failure then
  normally triggers one wait-and-retry. Centralizing runner construction keeps the
  budget classifier and the wiring from drifting: a newly-added op cannot ship
  ungated, and a guard test rejects an op that constructs a bare runner. REST
  calls (`gh api repos/…`), the probe itself, and non-GitHub backends are never
  gated. Each probe is bound to the triggering call's resolved authority, and
  cached budget readings are keyed by that canonical authority; a reading or
  invalidation for one GitHub host is never reused for another. The gate is
  best-effort: an unreadable probe never blocks real work.
- Under an enforced identity policy, an `api_read` that fails with
  `backend_rate_limited` for a principal that declares `read_fallback` (see
  `forge-identity-policy-v1.md`) is retried exactly once as that fallback
  principal, GraphQL and REST reads alike, instead of the same-credential retry.
  If the fallback is skipped, fails or is limited too, the caller gets the original
  error unchanged. Writes and `pr review-handoff inspect` never use the fallback.
  Inspection keeps the same viewer across the entire read. Without
  `read_fallback`, read behaviour is unchanged.
- Calls marked for a single attempt retain quota admission, timeout and identity
  checks. A throttle ends the call immediately, with no retry, fallback identity
  or deferred job, even when the proactive gate is off. A later attempt would
  act on a stale observation.
- Under an enforced identity policy, an ordinary write that fails with `backend_rate_limited`
  is never retried in place. It becomes a durable job under
  `<state>/forge-cli/write-queue/` (directories `0700`, files `0600`; symlinks,
  foreign owners and wrong modes are refused) and the caller gets a
  `write_queued` error (`UNAVAILABLE 69`, never success) whose `details` hold
  `job_id`, `not_before` and `command`.

  The job keeps the principal, target, program and original arguments, plus a
  copy of every file the call would have sent (`--input`, `--body-file`,
  `--notes-file`, `-F key=@path`, at most 1 MiB in total), with those arguments
  rewritten to the copy; it holds no token. The job id is a digest of that
  content, so queueing the same write again names the same job. `not_before` is
  the reset time of the throttled quota read from the free `gh api rate_limit`
  probe under the same identity, or now plus the poll interval when it cannot
  be read.

  A write that cannot be replayed faithfully (stdin payload, unreadable or
  oversized file, a secret in its arguments, a release create or upload, a
  non-GitHub backend) returns the original error with `details.queue` set to
  `unsupported`. The operation stops at the queued call: writes it made earlier
  were applied and later calls are not sent. Each queued job is one
  `write_queued` audit record. Only a call that sends a change is queued; a read
  made inside a write command, such as an existence guard, keeps its error. Without an enforced policy a write is not
  classified and keeps its existing behaviour. This replaces the in-place retry
  that `pr merge` and `pr ready` had under a policy.
- `forge-cli identity queue list|show <id>|run [--id <id>]` (envelope
  `cli.forge-cli.identity.queue.v1`; `list` and `show` are local reads, `run` is a
  provider mutation). `run` sends each pending job whose `not_before` has passed, once.

  A job is claimed by linking it from `pending/` into `running/`, which only one
  process can do, so concurrent runs send it at most once; the others report
  `claimed_elsewhere`. A job left in `running/` by a crash is reported as `unknown`
  and is never sent again automatically. For a finished job, `run --id` reports
  the recorded `succeeded` or `failed` outcome and any error kind without sending
  again. Only an unknown ID returns `write_queue_job_unknown`.

  Replay first checks that the job id is the digest of its content and that every
  payload copy holds the bytes that were snapshotted; a job that fails is `failed` with
  `write_queue_job_invalid` and is not sent. It then re-authorizes from scratch as the
  stored principal for `api_write`, with fresh actor verification; the replaying
  process's own asserted principal does not apply. A refusal before any request is made
  that clears by itself (a session bound to another principal, a missing credential or
  session binding, or an unavailable actor probe or audit stream) leaves the job
  pending as `skipped`. Other refusals fail the job. Both `backend_missing` and
  `backend_unauthenticated` can occur after a write starts, so neither permits a retry.

  Outcomes are `succeeded`, `failed` (with the error kind) and `rate_limited_again`. A
  job that is limited again returns to `pending` with a new `not_before` and `attempts`
  increased, because it was not executed; on the third such attempt it is `failed`. A
  replay is never queued a second time. Terminal jobs move to `done/` and their payload
  copies are removed. Replays are audited as `write_replayed` (a `sending` record before
  the request, then the outcome) and `write_replay_skipped`, with the job id, principal and
  reason; a replay whose `sending` record cannot be written is skipped, and `identity usage`
  ignores these records.

## Editing timeline comments

`issue comment-edit <comment-id> --body-file <path>` and
`pr comment-edit <comment-id> --body-file <path>` replace a timeline comment.
On GitLab, `--parent <issue-or-mr-iid>` is required for the parent-scoped notes
endpoint; it is not accepted on GitHub. The body file uses the comment content
guards; `-` reads standard input. Provider permission failures retain their
backend diagnostics. The success envelope includes the edited `body`, `id`,
`provider`, and, on GitLab, parent `number`. GitLab may normalize the stored
body, so its returned body can differ from the bytes sent.

## Provider detection

Provider resolution binds a provider, canonical authority, and optional
repository path before an operation builds backend argv:

1. `--provider` plus `--host` binds both explicitly. A syntactically valid
   custom authority is accepted unless it is positively classified as the
   other provider.
2. `--host` without `--provider` must classify as GitHub or GitLab.
3. `--provider` without `--host` uses an existing selected remote when that
   remote exposes a valid authority positively classified as the selected
   provider. A conflicting ambient remote is ignored in favor of the provider
   default for repository-independent commands and for repository-scoped
   commands with an explicit `--repo`. A repository-scoped command without
   `--repo` still relies on ambient remote authority, so a mismatched,
   malformed, or unclassified existing remote fails closed. Custom authorities
   always require `--host`.
4. With neither flag, the selected remote authority must classify as GitHub or
   GitLab; unknown authorities return `USAGE 64` with
   `error.kind=provider_unsupported`. Provider-resolution diagnostics never
   echo the raw remote URL or its userinfo.

Classification trusts only controlled provider names/suffixes (`github.com`,
`*.github.com`, `*.ghe.com`, `gitlab.com`, and `*.gitlab.com`); branding-like
prefixes such as `gitlab.attacker.example` are not trusted. `ssh.github.com`
canonicalizes to `github.com`, and `altssh.gitlab.com` to `gitlab.com`.
Non-default HTTPS ports remain part of the selected authority; SSH transport
ports are not treated as API ports.

For a repository-scoped command, explicit `--host` also requires an explicit
`--repo` or a repository derived from a remote with the same canonical
authority; otherwise resolution returns `repo_required` before backend
execution. Provider repository shapes are validated as described under Global
flags. Repository-independent commands retain any repository input for
context but skip its shape validation.

## Migration plan: agent-runtime-kit skills → forge-cli

This is the v1 acceptance target. Every row below MUST be reachable
through `forge-cli` before agent-runtime-kit can adopt the new CLI:

| agent-runtime-kit skill                        | forge-cli op                                            |
| ---------------------------------------------- | ------------------------------------------------------- |
| `create-github-pr` / `create-feature-pr`       | `forge-cli pr create --kind feature`                    |
| `create-bug-pr`                                | `forge-cli pr create --kind bug`                        |
| `close-feature-pr` / `close-github-pr` feature | `forge-cli pr merge` (+ optional `pr ready`)            |
| `close-bug-pr`                                 | `forge-cli pr merge`                                    |
| `deliver-feature-pr` / `deliver-github-pr`     | `forge-cli pr deliver --kind feature`                   |
| `deliver-bug-pr`                               | `forge-cli pr deliver --kind bug`                       |
| `gh-fix-ci`                                    | `forge-cli pr wait-checks` + skill's fix-and-push loop  |
| code-review outcome posting                    | `forge-cli pr review`                                   |
| `example:create-feature-mr` / `-bug-mr`        | `forge-cli pr create` (provider auto-detected gitlab)   |
| `example:close-*-mr` / `deliver-*-mr`          | same as github counterparts                             |
| `issue-lifecycle`                              | `forge-cli issue create|view|edit|comment|close|reopen` |
| `issue-follow-up`                              | `forge-cli issue create` (+ subsequent comments)        |
| program tracker upkeep                         | `forge-cli issue tracker lint|graph|tick`               |

Skills keep their bash shells. The shells:

- Resolve / construct branch names, body content, ticket slugs.
- Call `forge-cli`.
- React to `forge-cli`'s envelope (parse `error.kind`, retry on
  `UNAVAILABLE`, surface `policy` violations to the user verbatim).
- Handle local git operations: `git push`, `git checkout`, branch
  deletion locally, post-merge cleanup.

The shells stop wrapping `gh` / `glab` directly. The `gh pr create …`
and `glab mr create …` invocations are removed.

## Testing strategy

- **Atom unit tests.** Each op has a unit test pair: one against a
  recorded `gh --json …` fixture and one against a recorded `glab …
  -F json` fixture. Fixtures live under
  `crates/forge-cli/tests/fixtures/{github,gitlab}/<op>/`.
- **Exit-code matrix.** Per workspace policy, every binary ships an
  exit-code matrix test covering `success`, `usage`, `data`, and
  `runtime` paths. `forge-cli` extends it to cover `unavailable`
  (forced via `FORGE_CLI_GH_BIN=/bin/false`) and one `software` path
  (mangled fixture).
- **Parity test.** A single test harness drives both backends through
  the same op + the same logical input, then asserts the envelope is
  byte-identical except for `data.provider` and `data.url` host.
- **Dry-run smoke.** Every op supports `--dry-run`; integration tests
  use `--dry-run` to verify the constructed backend argv without
  actually contacting `github.com` or `gitlab.com`.
- **End-to-end is opt-in.** Tests that hit real GitHub / GitLab are
  gated behind `FORGE_CLI_E2E=1` and a designated sandbox repo.
  Default CI does not run them.

## Open questions / v2 candidates

- Releases (`gh release view / edit`) — GitLab requires
  glab + tag flow; could fit a `forge-cli release …` tree later.
- `gh api` passthrough — explicitly out of v1 because it defeats the
  lock-down value. Re-evaluate if a real workflow needs a non-CRUD
  call (e.g. CODEOWNERS, branch protection) and only then.
- Repo creation (`gh repo create`) — out of v1; rarely called from
  skills.
- Issue macros (`issue deliver`, `issue close-when-prs-merged`,
  `issue cross-link`) — tracked separately from the agent-runtime-kit skills.
- Gitea / Forgejo backend — would require a new third backend or a
  Forge-API client. Deliberately deferred until a concrete user
  surfaces.

## Automation read metadata

- `issue list` items include `body` and nullable `updated_at`. GitHub CLI and
  labeled REST list paths both populate them; GitLab maps `description` and
  `updated_at`.
- `issue view` includes nullable `closed_at` and `state_reason`. GitHub state
  reasons are normalized to lowercase (for example `completed` or
  `not_planned`); GitLab has no equivalent state reason and returns `null`.
- GitHub `repo view` includes `default_branch_head_sha`, fetched from the
  default branch commit REST endpoint using the same invocation identity and
  authority. Other providers return `null`. Delivery macros retain their
  existing repository metadata lookup and do not require a commit read.
  GitHub dry-run retains the initial `data.plan` and adds `data.follow_up.plan`
  for the commit read; `<encoded_default_branch>` (and unresolved owner/name
  when necessary) is a dependency placeholder, resolved by the first live read.
- The canonical PR metadata-and-checks read is two calls:
  `forge-cli pr view ID --repo owner/repo --format json`, then
  `forge-cli pr checks ID --repo owner/repo --format json`.
  Checks are a separate snapshot; consumers should use `head_sha` from PR view
  when they need to bind later decisions to a particular head.

### GitHub issue events

`forge-cli issue events <id> --format json` reads a GitHub issue's
[closure and reopen history](https://docs.github.com/en/graphql/reference/issues#closedevent).
It uses the issue number and repository selected by the usual Git remote or
`--repo owner/name` and provider options. GitLab and local return
`provider_unsupported` (exit 64).

The `cli.forge-cli.issue.events.v1` success envelope contains:

```json
{
  "schema_version": "cli.forge-cli.issue.events.v1",
  "ok": true,
  "data": {
    "provider": "github",
    "repo": "acme/widget",
    "number": 42,
    "events": [
      {
        "event": "closed",
        "actor": "maintainer",
        "created_at": "2030-01-01T00:00:00Z",
        "commit": null,
        "pull_request": {"number": 7, "url": "https://github.com/acme/widget/pull/7"}
      },
      {
        "event": "reopened",
        "actor": null,
        "created_at": "2030-01-02T00:00:00Z",
        "commit": null,
        "pull_request": null
      }
    ]
  }
}
```

`events` preserves GitHub timeline order and is empty when no events match.
Each event has a kind (`closed` or `reopened`) and the GitHub timestamp.
`actor` is the login when supplied. `commit` is an object with `oid` and `url`
when the provider supplies a commit as the closer. `pull_request` is an
object with `number` and `url` when the provider supplies a pull request as
the closer. Absent actors and references are `null`.

The query filters to closed and reopened events at GitHub and follows the
timeline cursor for up to 100 pages of 100 matching events each. A missing or
repeated next-page cursor, invalid response page, or continuation after the
page budget returns `issue_events_incomplete` (exit 65). Provider call failures
use the standard backend errors. Each failure returns a single error with
no partial event list. `--dry-run` returns the first query plan without
fetching timeline pages.

### GitHub issue and pull request label events

`forge-cli issue label-events <id> [--label NAME] --format json` reads
[additions](https://docs.github.com/en/graphql/reference/issues#labeledevent)
and [removals](https://docs.github.com/en/graphql/reference/issues#unlabeledevent)
for one GitHub issue or pull request. Use its repository number for `<id>`.
The optional label name matches exactly, including case. Events appear oldest
first, with timeline order preserved for ties. A successful read with no
matches returns an empty `events` array. An unavailable actor is `null`.

```json
{
  "schema_version": "cli.forge-cli.issue.label-events.v1",
  "ok": true,
  "data": {
    "provider": "github",
    "repo": "example/widget",
    "number": 42,
    "events": [
      { "event": "labeled", "label": "hold", "actor": "triage", "created_at": "2030-01-01T00:00:00Z" },
      { "event": "unlabeled", "label": "hold", "actor": "reviewer", "created_at": "2030-01-02T00:00:00Z" }
    ]
  }
}
```

Each page uses the selected principal's audited `api_read` path and GraphQL
request budget. The command reads up to 100 pages of 100 label events before
applying the filter. An incomplete timeline returns `issue_events_incomplete`
(exit 65). GitHub permission denials return `github_permission_denied` (65)
and exhausted provider requests return `backend_rate_limited` (69). Failures
omit `data`. GitLab and Local return `provider_unsupported` (64).
`--dry-run` shows the first query without reading any pages.

## Repository inventory and security reads

These commands are GitHub-only and read-only; other providers return
`provider_unsupported`. Every API call uses the detected authority and the
invocation's managed identity. Provider permission errors remain errors.

- `repo list --org ORGANIZATION [--source] [--no-archived] [--limit N]`
  emits `cli.forge-cli.repo.list.v1`: `provider`, `host`, `org`, `limit`,
  `limited`, and `items`. Each item contains `name`, `full_name`, `url`,
  `private`, `fork`, `archived`, nullable `default_branch`, and nullable
  `updated_at`. Source selection uses GitHub's `type=sources`; archived
  filtering happens before the limit. Pages are fetched until the filtered
  limit is reached or results are exhausted. The default limit is 100.
  Organization inventory has no checkout-repository scope; omit `--repo`.
  Managed principals must select a sole distinct profile, following the
  repository-independent read rules; ambiguity fails before credential probes.

- `security alerts list --repo owner/repo --kind
  dependabot|code-scanning|secret-scanning [--state STATE] [--limit N]`
  emits `cli.forge-cli.security.alerts.list.v1`: `provider`, `host`, `repo`,
  `kind`, `state`, `limit`, `limited`, and `items`. Items contain `number`,
  `state`, `url`, nullable `title`, `severity`, `created_at`, `updated_at`,
  `dismissed_at`, `fixed_at`, and `resolved_at`. The default state is `open`
  and the default limit is 100; pagination honors larger limits. Dependabot
  reads use `--include` to extract the next page's opaque `after` cursor from
  the HTTP `Link` header, and never send the unsupported numbered `page`
  parameter. The cursor is decoded and sent on another request bound to the
  selected repository and authority; pagination stops at the requested limit
  or when no next link remains. Code and secret scanning use numbered pages.
  See [GitHub's Dependabot alert parameters](https://docs.github.com/en/rest/dependabot/alerts#list-dependabot-alerts-for-a-repository).
  Dependabot
  accepts `open`, `dismissed`, `fixed`, and `auto_dismissed`; code scanning
  accepts `open`, `dismissed`, and `fixed`; secret scanning accepts `open`
  and `resolved`. `all` omits the provider state filter. Incompatible states
  fail with `alert_state_invalid`. Alert output selects safe metadata fields
  and never includes scanned secret values or code snippets.

- `security alerts dismiss NUMBER --reason false-positive|wont-fix|used-in-tests|mitigated
  --comment-file PATH` and `security alerts reopen NUMBER` change a GitHub
  code-scanning alert in the selected repository using the write-scoped identity.
  Dismissal requires a nonblank UTF-8 comment in a regular file of at most
  65,536 bytes. Provider-bound text guards reject local paths and other unsafe
  text.

- Alert transition JSON success schemas are `cli.forge-cli.security.alerts.dismiss.v1` and
  `cli.forge-cli.security.alerts.reopen.v1`; data contains `provider`, `host`,
  `repo`, `number`, `state`, `dismissed_reason`, `dismissed_comment`, and `url`.

- `--dry-run --format json` returns the planned PATCH without sending it.

- Invalid input exits 65; inaccessible or unknown alerts return
  `security_alert_not_found`, and denied permissions return
  `security_permission_denied` (both exit 65). A 404 can also mean the selected
  identity cannot access the repository; a 403 can also indicate an archived
  repository or unavailable security feature. Other provider errors retain the
  standard backend error contract.

- `security alerts view NUMBER --repo owner/repo --kind code-scanning
  --ref REF --commit SHA [--include-sarif]` emits
  `cli.forge-cli.security.alerts.view.v1`: `provider`, `host`, `repo`, `kind`,
  `reference`, `commit_sha`, `alert`, `instances`, `sarif_requested`,
  `sarif_scope`, and `analyses`. The ref is required and the commit must be a
  full 40-character SHA. This reader supports code scanning only; the existing
  list reader retains its metadata-only contract for all alert families.

  `alert` contains selected alert/rule/tool/status metadata. `instances` contains
  only exact ref/commit matches, including their analysis key, environment,
  category, state, message, and location. The alert's default-branch
  `most_recent_instance` is never substituted for a matching instance.
  `security_instance_not_found` means no requested instance was found, not
  that an alert is fixed or absent from the pull request.

  Without `--include-sarif`, no analysis endpoint is called and `analyses` is
  empty. With it, analysis metadata must match the ref, commit, instance
  configuration (analysis key, environment, category), and tool name. All
  configuration fields must be present strings; only environment may be empty.
  Tool names must be present and nonempty. A nonempty alert tool GUID must
  also match; absent or null alert GUIDs use name matching, without requiring
  equal tool versions. Each `analyses` item contains selected `metadata` and
  provider `sarif`.

  `sarif_scope` is `analysis`: SARIF may contain code snippets and other alerts
  in that analysis. Correlate provider result properties such as
  `github/alertNumber` / `github/alertUrl`, rules, and locations before assigning
  source/intermediate/sink steps to an alert. Code flows are preserved as
  supplied; absent flows do not establish clearance. See
  [GitHub's code-scanning analysis media type](https://docs.github.com/en/rest/code-scanning/code-scanning#get-a-code-scanning-analysis-for-a-repository).

  Missing matching analysis metadata returns `security_analysis_not_found`.
  Instance and analysis inventory reads each stop after ten 100-row pages;
  reaching that bound returns `security_read_incomplete`, with no partial
  success payload. Each backend call has a 30-second timeout and the existing
  8 MiB capture limit per stream. The entire read allows at most 32 requests,
  120 seconds, and 16 MiB cumulative captured evidence. Exhausting the command
  budget returns `security_read_limit`; backend capture overflow returns
  `backend_output_limit`. Neither emits partial evidence.

  Provider access refusals remain errors. All calls are fixed GET endpoints
  under the selected authority/repository; response URLs are not followed.
  `--dry-run` previews only the first alert request, without calls.

- `security settings view --repo owner/repo` emits
  `cli.forge-cli.security.settings.view.v1`: `provider`, `host`, `repo`, and
  nullable `security_and_analysis`. A missing block means the provider did
  not expose settings to this identity; it does not mean features are disabled.
  GitHub requires appropriate repository or organization permissions to expose
  that block. See the [GitHub repository API](https://docs.github.com/en/rest/repos/repos).

- Security reads use explicit or remote-derived repository identity rules,
  including credential, actor, permission, and repository coverage checks.

- `--dry-run` emits the first request's exact `data.plan` without calling the
  backend. `limited=true` indicates the returned count reached the requested
  bound; it does not prove that more results exist.
