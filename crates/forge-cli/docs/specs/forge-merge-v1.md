# forge-cli: Pull request merge

Part of the [forge-cli v1 contract](forge-cli-spec-v1.md). Shared provider
parity, naming, [lock-down rules](forge-cli-spec-v1.md#lock-down-policy),
[exit codes](forge-cli-spec-v1.md#exit-code-map), and
[configuration](forge-cli-spec-v1.md#configuration) remain in the main spec.
The [operation catalog](forge-cli-ops-v1.yaml) owns backend mappings,
validation rules, and output schema versions.

## Operations

### `pr dequeue`

`forge-cli pr dequeue <id> --expected-head <sha> --reason <text>` targets
one open GitHub PR. Supply a positive number, a full 40-digit hexadecimal PR
head and a reason of 1–2000 bytes after trimming. The same text and credential
checks apply as for `run cancel`. The operator keeps the
`cli.forge-cli.pr.dequeue.v1` receipt as the reason record. No comment,
label, review, draft, branch or auto-merge update is sent.

- `--dry-run` verifies the open state, queue membership and both PR heads.
  It returns `outcome=dry_run`, the entry and checks. It cannot prove
  permission to write.
- Immediately before writing, the command reads the PR ID, number, state,
  head, auto-merge request and queue entry. Both the PR and the entry's
  associated PR must match the requested head. The synthetic group commit
  never authorizes removal.
- GitHub's [input](https://docs.github.com/en/graphql/reference/pulls#dequeuepullrequestinput)
  takes the PR node ID and an optional `clientMutationId`. There is no head
  or entry condition. If the entry leaves and another head is queued in
  the gap after the read, the single mutation may remove the replacement.
  There is no automatic retry, deferred replay or requeue.
- The [response](https://docs.github.com/en/graphql/reference/pulls#dequeuepullrequest)
  can return a client ID and a nullable `mergeQueueEntry`. Success requires
  the previous entry ID in that response and a fresh observation of the
  same open PR and head with `isInMergeQueue=false`, `mergeQueueEntry=null`
  and no active auto-merge request. The receipt reports `outcome=dequeued`,
  `merge_queue.queued=false`, the previous entry and position, repository,
  PR number, expected and observed heads, and reason.

GitLab and local targets return `provider_unsupported` (64). Refusals (65)
include `head_mismatch`, `pr_closed`, `pr_merged`, `not_queued` and
`github_permission_denied`. GitHub may first deny permission on the mutation.
Invalid heads and reasons fail before the provider request.

| Unverified result (69) | What the operator knows |
| --- | --- |
| `dequeue_head_changed` | A replacement may have been removed. Check `error.details.observed_head` before acting. |
| `merged_during_dequeue`, `closed_during_dequeue` | The PR is no longer open. |
| `queue_entry_gone` | GitHub reported prior absence and the read confirmed it. |
| `still_queued` | The acknowledged removal did not leave the PR out of the queue. |
| `auto_merge_active` | Auto-merge could put it back. Inspect the PR before changing that setting. |
| `dequeue_unknown` | A read was incomplete, the response was lost or ambiguous, or the entry ID did not match. Inspect the PR before any new attempt. |

### Merge-queue rescue

`pr merge <id> --bypass-queue --expected-head <sha> --expected-base <branch>
--reason-file <path> --dry-run` checks a single GitHub PR. The expected
head is a full 40-digit commit SHA. The default branch must match exactly.
The file holds up to 2000 bytes of UTF-8 justification plus an optional final
newline. The CLI trims whitespace before computing the SHA-256 digest.

Rescue preserves ordinary worktree, freeze, hold, review policy, review thread,
task and branch dependency checks. It rejects gate overrides, explicit methods
and queue timeouts. The open, non-draft PR must be mergeable. GitHub must
report approval and an effective native approval on this exact head from a
reviewer with verified push access (`authorCanPushToRepository`). Any
outstanding change request blocks rescue. The required set must be complete
and nonempty.
Skipped, neutral, pending and optional checks cannot prove success.

Both policy reads must report `isInMergeQueue=false` for preview and live
rescue. Missing or unreadable membership blocks rescue. A queued PR returns
`rescue_pr_queued` before any write. Only an explicit [`pr dequeue`](#pr-dequeue)
can request removal in this procedure.

The queue method must be allowed by the repository.
[Active branch rules](https://docs.github.com/en/rest/repos/rules#get-rules-for-a-branch)
identify applicable rulesets. The CLI reads each through the repository
endpoint with read fallback disabled. Each queue ruleset must report
`current_user_can_bypass=pull_requests_only`. A broader or unknown grant,
incomplete page, or inconsistent response blocks rescue. Preview returns
individual gate results without a write.

Omitting `--dry-run` permits one bounded admin merge attempt using the queue
method. The request includes `--match-head-commit`. GitHub checks the head
atomically, but the base, reviews and authority can change after the final
reads. A fresh PR read must confirm the same number, URL, head and base,
merged state and a full merge commit SHA. This read can confirm a merge even
when the attempt returned no acknowledgement.

The receipt records the repository, PR number, head, base, method, reason
digest, UTC timestamp, `acknowledged`, outcome and merge SHA. The flag
`acknowledged` is true exactly when `gh pr merge` exits zero. It cannot
prove delivery. If the PR joins the queue after the last policy read,
`gh` can exit zero without sending a merge request. Only the fresh read
can confirm a merge.

Confirmed merges return the receipt in `data` with the full-validation
command template.
An inconclusive read returns `rescue_outcome_unknown` with a nonzero exit
and the receipt in `error.details` with a null merge SHA. Text mode also
prints the receipt. Rescue never retries or dispatches a workflow.
Follow the [recovery and validation steps](../../README.md#merge-queue-rescue)
after the last confirmed merge.

### `pr merge`

- Preconditions enforced before invoking the backend:
  - PR exists and is not draft (call `pr ready` first if needed);
  - working tree clean;
  - required checks all green **and at least one check reported**
    (re-checked even if `pr wait-checks` succeeded earlier — TTL-zero
    gate). A head with no required checks and no visible rows is refused
    with `checks_not_registered`; `--allow-no-checks` with a non-empty
    `--allow-no-checks-reason` bypasses it and records the reason in
    `data.no_checks_override_reason`. `pr deliver` accepts the same pair
    and forwards it to its wait-checks and merge steps. Without the flags,
    a `[checks] none = true` declaration with a non-empty `none_reason` has
    the same effect and records that reason in the same field — read from
    the `.forge-cli.toml` committed on the base branch
    (`refs/remotes/<remote>/<base>`), never the working tree, so a PR head
    cannot waive its own gate;
  - target branch is the repo default branch OR explicitly approved
    via `--allow-non-default-base`;
  - when resolved review convergence is enabled, no current-head native
    `CHANGES_REQUESTED`, and any already-observed configured bot activity has
    stayed quiet for the resolved quiet period; the initial provider view must
    also expose a non-empty head OID or the merge fails closed with
    `review_convergence_head_missing`;
  - existing review-loop ledgers are gated independently of the quiet-
    convergence override: the latest typed state is bound to the exact merge
    head, has no active hard stop, and has no open blocking findings. Enabling
    review convergence requires an explicit genesis observation when no ledger
    exists. Explicit `--review-convergence=false` permits an absent observation
    even when a designated-review handoff exists; it does not waive an existing
    observation or its designated-publication checks. The complete trusted
    chain is still validated. The chain tip must remain unchanged through the final pre-merge
    recheck; there is no force/rationale bypass for existing state;
  - no non-outdated unresolved review threads (outdated unresolved threads
    are mechanically dispositioned `stale` and recorded, not blocking) OR
    the remaining live threads explicitly bypassed via
    `--allow-unresolved-threads` with a recorded
    `--allow-unresolved-threads-reason`;
  - no unchecked task-list items in the description OR explicitly
    bypassed via `--allow-unchecked-tasks` with a recorded
    `--allow-unchecked-tasks-reason` (the description is the delivery
    contract: every `- [ ]` is checked off or rewritten as
    dispositioned before merge);
  - on GitHub, no active merge freeze (an open `merge-freeze` issue) OR every
    active freeze named with `--allow-merge-freeze` plus a recorded
    `--allow-merge-freeze-reason`. A base branch that requires a merge queue
    lands through `enqueuePullRequest` instead of the direct merge API (policy
    18);
  - `--method squash|merge|rebase` (default `squash`, configurable
    per repo).
- Direct callers may pass `--expected-head <sha>`. The first provider snapshot
  must still expose that exact head or the command returns
  `test_first_evidence_provider_head_mismatch` before any merge mutation. The
  same reviewed head remains bound through the provider merge compare-and-swap.
- Direct callers may pass `--expected-base <branch>`. The first provider
  snapshot must expose that exact target or the command returns
  `delivery_base_mismatch` before any merge mutation.
- With convergence enabled, complete native-review and review-thread/comment
  snapshots are fetched once more after the thread/task gates and immediately
  before the provider merge. A late request blocks; any semantic digest change,
  including removal or cleanup after the quiet snapshot, returns
  `review_convergence_activity_changed` so the caller can rerun convergence.
- `--dry-run` validates the same enabled-policy provider contract as live
  merge and includes the resolved policy in `data.review_convergence`. GitLab
  therefore returns `provider_unsupported` before either path touches the
  provider. `pr deliver --no-merge` remains exempt because it has no merge
  convergence phase.
- Post-merge: deletes the remote branch (default `true`, disable via
  `--keep-branch`). Before requesting deletion, read all open PRs/MRs targeting
  the source branch in its repository/project. If any dependents remain, merge
  while preserving the branch and report their numbers/URLs in `branch_cleanup`.
  Retarget dependents before subsequent cleanup; the CLI does not retarget them
  automatically.

  `--delete-branch-even-if-stacked` explicitly permits deletion
  and records a warning that dependents may close; it conflicts with
  `--keep-branch`.

  Failed or malformed dependency reads defer the merge with
  `branch_dependencies_unavailable`. GitHub automatic branch deletion with
  dependents defers the merge with `stacked_branch_auto_delete`, since omitting
  the cleanup flag cannot preserve the branch in that configuration, including
  `--keep-branch` and `[merge].delete_branch=false` on GitHub. The same
  dependency guard runs through `pr deliver`; its override defaults to false.
  Dry-run remains a backend plan preview; dependency checks run during live merge.

  GitHub passes `--match-head-commit <head_sha>`;
  GitLab performs the merge mutation through
  `glab api --method PUT projects/<project>/merge_requests/<iid>/merge`
  after all gates pass, including `sha=<head_sha>` when the MR view
  exposes it so the source branch HEAD cannot drift silently between
  checks and merge. If a backend reports failure after another actor completed
  the merge, idempotent recovery succeeds only when the merged head still
  equals that same OID.
- Output schema: `cli.forge-cli.pr.merge.v1`,
  `data = { number, url, merge_sha, method, deleted_branch, branch_cleanup?,
  unchecked_tasks_override_reason?, unresolved_threads_override_reason?,
  no_checks_override_reason?,
  stale_thread_dispositions?, review_convergence?, review_loop? }`.
  `unchecked_tasks_override_reason` / `unresolved_threads_override_reason` /
  `no_checks_override_reason` are
  present only when the matching bypass was used; `stale_thread_dispositions`
  lists the outdated threads dispositioned `stale` at rule 13 (omitted when
  none). The additive convergence snapshot contains
  `required`, `head_sha`, `observed_reviews`, `stale_reviews`,
  `unresolved_threads`, `changes_requested_by`, `missing_reviewers`,
  `latest_activity_at`, `quiet_until`, `quiet_period_ms`, `timeout_ms`,
  `waited_ms`, and the resolved `bots`. It is absent while the feature is off.

### Assigned review depth

For active, enrolled medium and high PRs, direct merge and queue entry
require [assigned review evidence](forge-review-state-v1.md#review-depth-and-reverse-checks)
covering the admitted comparison. Missing coverage fails with
`review_scope_required`. High requires a reverse check
(`review_reverse_check_required`) unless the complete comparison proves no
production path changed and no changed test survives. Both routes verify
this exemption and require the assigned reviewer to account for each
deleted test file.

The merge provider verifies the original comparison. It reads the named
production and test files at the checked
revision, subsequent ledger heads and current head. For production deletions
and old rename paths it verifies the merge-base blob and continued absence.
A restored path, incomplete read, content or mode change, rename or
unexpected deletion fails with
`review_reverse_check_stale`. Repeat the check on the new head. Unrelated
repairs retain the check.

Both routes repeat the file checks at final admission, including with
`--review-convergence=false`. The writer's reads only give early errors.
Removing the section disables depth enforcement. Existing records retain
their original digests.

### Review exceptions

With trusted risk policy, use `pr deliver --no-review` for an eligible
same-repository change. Ordinary documentation and additive tests use quick
review. The delivery command checks the default policy before opening a PR.
After visible checks finish, it verifies the entire comparison and the
delivery owner's provider identity and repository permission. A recorded
assignment, existing finding history or an active hold blocks admission.
`--no-merge` can publish the verified observation and leaves the draft in place.
The same request reuses a matching receipt.

The only eligible classes are the allowlisted outputs verified below.
The delivery and merge gates require successful, nonempty required CI bound
to the exact SHA. Skips, neutral results, pending jobs and the empty-check
override cannot qualify. Both direct merge and queue entry revalidate the
ledger tip, exact subject, trusted policy and green checks. Native convergence
opt-out carries the same tier obligations.

- **Release bumps** use the repository's release-only detector on the exact
  branch and head. A manual manifest edit follows the normal review path.
- **Devlog folds** compare the retired fragments with the result of folding
  and indexing them in isolation. A manual edit cannot qualify by path.
- **Generated output** needs a required job named by `generated_check` in the
  trusted policy. The repository must bind that job to CI which regenerates
  and compares the complete allowlist. An absent reproduction job refuses
  the request even when the remaining checks pass.

Release and fold verification requires the immutable provider commits to
be available locally. The verifier checks the trusted base detector against
its pinned digest and reads candidate objects without checking out the head.
An unknown detector version requires ordinary review. A missing policy keeps
ordinary delivery available and refuses explicit exceptions. Policy activation
is a separate repository decision after every ledger reader and writer has
the matching release.
