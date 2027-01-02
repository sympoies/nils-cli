# forge-cli

Provider-neutral CLI for remote forge operations (personal inbox discovery,
PR/MR lifecycle, Issue lifecycle, CI wait, and repository label catalog
maintenance). Two backends ship together: GitHub (wraps `gh`) and GitLab
(wraps `glab`). Adopts `cli-output-contract-v1` from day one.

## Read first

- Docs index: [docs/README.md](docs/README.md)
- Contract: [docs/specs/forge-cli-spec-v1.md](docs/specs/forge-cli-spec-v1.md)
- Op catalog: [docs/specs/forge-cli-ops-v1.yaml](docs/specs/forge-cli-ops-v1.yaml)
- Workspace envelope contract:
  [`/docs/specs/cli-output-contract-v1.md`](../../docs/specs/cli-output-contract-v1.md)

## Quick start

```sh
cargo run -p nils-forge-cli -- --help
cargo run -p nils-forge-cli -- inbox status --format json
cargo run -p nils-forge-cli -- auth status --format json
cargo run -p nils-forge-cli -- completion zsh
cargo run -p nils-forge-cli -- label audit --catalog labels.yaml --format json
cargo run -p nils-forge-cli -- pr deliver --kind feature --dry-run --format json
cargo run -p nils-forge-cli -- pr review 123 --decision comments-only --comment-file review.md --mirror-issue --issue 456 --format json
cargo run -p nils-forge-cli -- pr review edit 123 --review 456 --body-file review.md --format json
cargo run -p nils-forge-cli -- pr review validate --comment-file review.md --thread-file review-threads.json --format json
cargo run -p nils-forge-cli -- pr review validate --specialist-report --comment-file review.md --thread-file review-threads.json --format json
cargo run -p nils-forge-cli -- pr review validate 123 --check-diff --comment-file review.md --thread-file review-threads.json --format json
cargo run -p nils-forge-cli -- pr review 123 --decision comments-only --submit-review --expected-head <sha> --comment-file review.md --thread-file review-threads.json --format json
cargo run -p nils-forge-cli -- pr review 123 --decision approve --metadata-only --native-review-url <review-url> --native-review-author <app-login> --issue 456 --mirror-issue --format json
cargo run -p nils-forge-cli -- pr reviews 123 --format json
cargo run -p nils-forge-cli -- pr pending-review inspect 123 --review PRR_pending --format json
cargo run -p nils-forge-cli -- pr pending-review resume-submit 123 --review PRR_pending --review-run-id <digest> --expected-head <sha> --expected-commit <sha> --expected-snapshot <digest> --decision comments-only --format json
cargo run -p nils-forge-cli -- pr pending-review delete 123 --review PRR_pending --expected-head <sha> --expected-commit <sha> --expected-body-file review.md --confirm-abandoned --dry-run --format json
cargo run -p nils-forge-cli -- pr merge 123 --expected-head <reviewed-sha> --review-convergence --format json
cargo run -p nils-forge-cli -- repo freeze status --format json
cargo run -p nils-forge-cli -- repo hook list --repo OWNER/NAME --format json
cargo run -p nils-forge-cli -- org hook list --org ORG --format json
cargo run -p nils-forge-cli -- issue label-events 123 --label hold --format json
cargo run -p nils-forge-cli -- issue tracker lint 123 --check-state --format json
cargo run -p nils-forge-cli -- issue tracker graph 123 --write --format json
cargo run -p nils-forge-cli -- issue tracker tick 123 --item S2 --pr owner/repo#45 --comment-file note.md --format json
cargo run -p nils-forge-cli -- repo push-default --expected-base <sha> --reason-file reason.md --dry-run --format json
cargo run -p nils-forge-cli -- repo push-default --default-branch-receipt receipt.json --expected-base <sha> --reason-file reason.md --dry-run --format json
```

Repository-scoped commands derive their target from the selected Git remote.
Use `--remote <name>` to select a remote other than `origin`. For the local
provider, `--store-root <path>` overrides `FORGE_CLI_LOCAL_STORE`; it does not
affect GitHub or GitLab operations.

Use `--caller-site <label>` (or `FORGE_CALLER_SITE`; the flag wins) to tag
identity audit records with a short `[a-z0-9._:-]` caller label so usage can be
grouped by caller and principal. See the
[identity audit contract](../nils-common/docs/specs/forge-identity-policy-v1.md#diagnostics-and-audit).

`forge-cli identity usage [--since <WHEN>] [--until <WHEN>]` is a read-only summary
of that audit trail: authorized provider calls and refusals grouped by principal and
caller label and command (an unset label shows as `(unset)` and an unknown command
as `(unknown)` in text; both are `null` in JSON). `WHEN`
is an RFC 3339 timestamp or an age such as `30m`, `24h` or `7d`; the window is
`[since, until)` and defaults to the last 24 hours.

`forge-cli identity queue list|show <id>|run [--id <id>]` observes and replays writes
that were queued after a provider rate limit (`write_queued`). `run` sends each due job
once, after its `not_before` time, as the principal it was queued under; `list` and
`show` report `pending`, `unknown` (claimed but never finished), `succeeded` or
`failed`. See the forge-cli spec for the replay rules.

## User language policy

The [language policy reference](docs/specs/forge-cli-spec-v1.md#language_check--user-language-policy)
shows how to select English for an organization and Han text for a specific
repository. The policy defaults to off. When it is on, a mismatching provider
write stops before any provider call; pass `--allow-language-mismatch "<reason>"`
when the other language is intentional (i18n strings, quoted text).

## Private names in public repositories

The user-global [`[private_terms]` policy](docs/specs/forge-cli-spec-v1.md#private_terms--private-names-in-public-repositories)
lists names, such as host names, that must not appear in a public issue, PR or
comment. A match stops the write before any provider call and names the term and
line; pass `--allow-private-terms "<reason>"` for a false positive.

## PR body section headings

Use `--kind test` with a `## Test changes` section for additive test coverage
of already-correct behavior. Use `--kind bug` and a bug-fix record for
test repairs such as a flake fix. See the [test-first evidence
gate](docs/specs/forge-cli-spec-v1.md#test_first--test-first-evidence-gate)
for admission rules and examples.

`pr create`, `pr edit`, and `pr deliver` require non-empty H2 sections named
`## Summary` and `## Test plan` by default. To use other headings, configure
both names (or just the one to override) in the repository's `.forge-cli.toml`:

```toml
[body]
summary_heading = "## 摘要"
test_plan_heading = "## 驗證"
```

These names apply to delivery previews, newly created PRs, and adopted PRs'
provider bodies. Headings match exactly, including the `##` prefix and following space; no
localized synonyms are inferred. Repository values override user-global
`[body]` defaults field by field. An unset heading retains its English default
when neither configuration layer supplies it.

## GitHub release, workflow, and comment writes

These narrow commands use the same selected-principal binding as issue/PR
writes. Supply `--repo owner/repository` or run inside a checkout with the
intended remote. GitLab and Local are unsupported for these commands.

```sh
forge-cli --repo example/widget release create v1.0.0 --title 'Release 1.0.0' --notes-file notes.md --verify-tag --draft
forge-cli --repo example/widget release upload v1.0.0 artifact.tar.gz
forge-cli --repo example/widget release delete-asset v1.0.0 artifact.tar.gz --expect-sha256 "artifact.tar.gz=$SHA256" --dry-run
forge-cli --repo example/widget release view v1.0.0 --format json
forge-cli --repo example/widget release edit v1.0.0 --notes-file notes.md
forge-cli --repo example/widget release delete evidence-check --cleanup-tag
forge-cli --repo example/widget workflow dispatch build.yml --ref main --input mode=check
forge-cli --repo example/widget run rerun 42 --job 19 --expected-head "$EXPECTED_HEAD"
forge-cli --repo example/widget comment edit 123 --body-file correction.md
forge-cli --repo example/widget comment delete 123 --kind review --dry-run
forge-cli --repo example/widget comment redact 123 --inspect
forge-cli --repo example/widget comment redact 123 --expected-author alice --expected-body-sha256 "$BODY_SHA256" --body-file replacement.md
```

Comment IDs are native database IDs: the default `issue` kind covers issue/PR
timeline comments; `review` selects diff review comments. Workflow input values
remain literal strings, and dispatch success records acceptance rather than run
completion. Use `--dry-run` to inspect a plan without writing. See the
[command contract](docs/specs/forge-cli-spec-v1.md#release-create--release-upload)
for flags and typed outputs. Asset deletion validates all names and optional SHA-256 guards before deleting;
JSON output includes each selected asset’s former size and provider digest.

A dry run reads the release and lists the selected assets without deleting them.
A provider failure during deletion can leave earlier requested assets deleted;
inspect the release before retrying.

Release and deletion commands require the caller's
existing authorization. Canonical SemVer tags require `--allow-version-tag`
for release deletion; `--cleanup-tag` separately opts into tag removal. The
[release lifecycle contract](docs/specs/forge-publication-admin-v1.md#release-view--release-edit--release-delete)
describes target resolution, notes readback and partial deletion failures.

`comment redact` replaces another author's issue/PR timeline comment (not review
diff comments). `--inspect` prints the author and the SHA-256 of the exact body
without the body; the write requires the expected author, that digest and a
replacement file, and its digest check is read-then-write, not atomic. See
[`comment redact`](docs/specs/forge-publication-admin-v1.md#comment-redact) for
permission checks and refusal codes.

## Empty repository bootstrap

`repo bootstrap` creates one signed zero-parent commit and publishes it as the
first branch of an empty repository. It supports a new GitHub user or
organization repository, a new GitLab user or group project (including
subgroups), an explicitly selected existing empty GitHub or GitLab repository,
and the existing private Forgejo creation flow. Supply `--provider`,
`--repo namespace/name`, `--owner-kind`, a safe
`--default-branch`, one or more regular repository-root `--file` inputs, a
Semantic Commit `--message`, and a regular `--reason-file` recording the
operator's authorization.

The default visibility is private; public GitHub
or GitLab repositories require `--visibility public`. For GitLab, use
`--owner-kind org` for a group or subgroup and `--owner-kind user` for the
authenticated user's namespace. Bind a self-managed instance with
`--host gitlab.example.com`. Forgejo remains private only. Explicit `--file` inputs are staged even when Git
ignore rules match them.

```sh
forge-cli --provider github --repo OWNER/REPO --dry-run repo bootstrap \
  --owner-kind org --visibility public --default-branch main \
  --file README.md --message 'chore: initialize repository' \
  --reason-file authorization.txt
forge-cli --provider github --repo OWNER/REPO repo bootstrap \
  --owner-kind org --visibility public --existing-empty --default-branch main \
  --file README.md --message 'chore: initialize repository' \
  --reason-file authorization.txt
forge-cli --provider gitlab --host gitlab.example.com --repo GROUP/SUBGROUP/PROJECT \
  repo bootstrap --owner-kind org --default-branch main \
  --file README.md --message 'chore: initialize repository' \
  --reason-file authorization.txt
```

Omit `--existing-empty` to create a new empty repository; include it only when
adopting a repository that already exists and has no refs. The CLI records an
exact-input receipt before creation or push, verifies the local signature and
zero-parent ancestry, reads back the exact remote branch and provider signature,

The CLI reads GitHub and GitLab API status from the HTTP response header,
rejects additional GitLab branches or tags, and never retries an ambiguous first push. Receipts use schema v2; any other schema is
rejected as unsupported with the receipt path, and the owner reconciles it against the
remote state before removing it. If interrupted, inspect the receipt
reported in the error and repeat the same command with `--resume`. If an
attempted push has no remote branch, resume stops for manual reconciliation. A completed
matching receipt is idempotent.

To abandon an incomplete receipt, repeat the
bootstrap command with `--abandon` instead of `--resume`. The receipt and local
checkout are archived under the bootstrap state directory; an existing archive
must be retained or moved before another abandonment. This operation never
deletes the remote. Inspect it first: an empty remote must be removed or reused
by the operator (with `--existing-empty` where supported). A push may have
already populated it. Nested paths belong in a normal managed
worktree and PR after the initial branch exists.

`repo push-default` is a narrow, policy-driven exception to PR delivery. It
requires a clean non-default checkout whose `HEAD` is exactly one locally
verified signed commit ahead of `--expected-base`; proves fast-forward ancestry;
uses an exact-old-object lease as a compare-and-swap; and verifies the remote
SHA afterward. The selected remote must expose exactly one push URL, and that
actual destination must match the provider repository; all remote reads and the
push are pinned to that URL. HTTP(S) userinfo and any second-stage Git URL
rewrite are rejected, including empty rewrite prefixes that match every URL.
Release builds fix the Git executable, timeout, and
capture cap; provider metadata and every Git subprocess are bounded. The
command exposes no caller-controlled force mode. Callers remain responsible for
obtaining explicit user authorization and recording it in a regular
`--reason-file`.

`--default-branch-receipt` adopts a prior governed default-branch commit as the
only checked-out-default exception. It strictly parses the final receipt and
revalidates the repository fingerprint, branch, exact head/parent/tree,
signature, one-commit ancestry, live remote base, destination, compare-and-swap,
and read-back. Receipt creation is not push authorization; provider delivery is
a separate explicit action. Adoption is eligible only for an
`aligned` to `ahead-by-one` receipt. Preview output and removed receipt schemas
are rejected before any provider or Git delivery operation.

Version 1.25.11 is the coordinated local cutover boundary: it accepts only
`--default-branch-receipt` and the matching final receipt schema. Version
1.25.10 and earlier use `--local-default-receipt`. The removed option and
receipt are intentionally not aliases, so `forge-cli` must be deployed with
the matching 1.25.11 `semantic-commit` before any governed receipt is adopted.
This source boundary does not itself publish or authorize a release.

`--thread-file` is for actionable findings only: max 50 threads, 16 KiB body
each. Use `pr review validate` for local schema/privacy checks, and add
`--check-diff` with a PR id when you want GitHub changed-file/line validation
before posting. Put non-blocking notes in the review body.

Add `--specialist-report` when the body must satisfy the canonical specialist
Review Report marker, fields, verdict vocabulary, and findings table. This is
opt-in so generic review comments remain valid. When an owner App has already
published the authoritative native review, use `--metadata-only` with that
same-PR `--native-review-url` and its expected `--native-review-author` App
login; forge-cli reads the review back and verifies its URL, decision state,
and author before posting a concise personal metadata breadcrumb and, when
requested, an issue mirror. Metadata-only mode rejects bodies, threads, native
submission, or a mismatched provider review before mutation.

`forge-cli` does NOT introduce a `--json` boolean flag. Use
`--format text|json` exclusively.

Native review convergence is compatibility-preserving and off by default.
Enable it per invocation with `--review-convergence`, per repository in
`.forge-cli.toml`, or in the user-global config. The first `observed` bot mode
never waits for a bot that has not submitted a review. Once relevant
current-head review activity exists, it waits for the configured quiet period,
reports bounded native review summaries, and blocks native
`CHANGES_REQUESTED`. The complete paginated review snapshot is read again
immediately before merge; partial provider data (including a review without a
commit OID) or late review activity fails
closed, and the initial non-empty provider head is bound through the final
merge compare-and-swap. GitHub is the only supported provider in v1; enabled
GitLab dry-runs fail with the same `provider_unsupported` result as live runs.
Merge and deliver dry-run envelopes expose the resolved policy under
`data.review_convergence`. Existing unresolved-thread enforcement remains an
independent merge gate. See the contract for config precedence, duration
bounds, and the JSON snapshot.

Provider-valid pending reviews are listed separately under
`pr reviews data.pending_reviews`; they are not submitted review activity.
`pr pending-review inspect` reads the exact draft plus every inline-comment page
and returns a stable snapshot digest and `receipt-bound` or `unmarked`
provenance. Use `resume-submit` for an exact receipt-bound transaction; it adds
no duplicate content and also succeeds idempotently when submission completed
but its response was lost. Use guarded `submit --confirm-unmarked-submit` only
after inspecting an unmarked draft. `discard` is destructive and needs a
second `--confirm-inline-content-loss` when the snapshot contains inline
comments. None of these recovery paths deletes and recreates inline content.

The older `pending-review delete` remains a body-only compatibility surface for
a confirmed abandoned draft. It verifies exact head, commit, body, PR
membership, `PENDING` state, `viewerDidAuthor`, and `viewerCanDelete`; any inline
comment fails closed. It works for GitHub App installation actors without the
user-only `GET /user` endpoint. GitHub provides no content CAS for deletion, so
a small final-read-to-mutation race remains.

Direct `pr merge` callers can pass `--expected-head <sha>` and
`--expected-base <branch>` to bind the merge to the head and target they
reviewed. Provider drift then fails before the merge mutation; `pr deliver`
binds both values internally. A requested `--base` is exact throughout lookup,
adoption, create read-back, ready, and merge; `--allow-non-default-base` only
authorizes that named target and never widens it to another non-default branch.

On GitHub, `pr merge` also honors a repository-wide merge freeze. The freeze
record is an open issue labelled `merge-freeze`, managed with
`repo freeze start --reason <text> [--until <time>]`, `repo freeze end
[--issue <n>]`, and `repo freeze status`. While a freeze is open the merge fails
closed with `merge_freeze_active`. The freeze holder can still merge by naming
every active freeze with `--allow-merge-freeze <issue>` and giving a
`--allow-merge-freeze-reason`, which is recorded as `merge_freeze_override`.
The record lives on the provider, so it works on private repositories that
cannot use branch protection or a merge queue. The freeze is read again
immediately before the merge or enqueue, so a freeze started while the gates
ran still blocks. `pr deliver` has no freeze bypass; a freeze holder merges with
`pr merge --allow-merge-freeze`. A GitHub Enterprise Server whose schema has no
merge queue is treated as queueless, and only its freeze list is read.

On GitHub, `repo hook` and `org hook` list webhooks (secret redacted) and
change only a hook's URL (`set-url`) or active flag (`set-active`). Each
write is a compare-and-swap on the current value, so a rerun reports
`already_set` and a rollback swaps the values.

`hook batch --file rows.json` applies many rows, validated up front and reported
per row. `org hook create` takes the secret only from `--secret-env`.
Organization hooks need an owner token with `admin:org_hook`. The contract is in
[webhook commands](docs/specs/forge-webhooks-v1.md); before a real migration,
run the [smoke procedure](docs/runbooks/webhook-migration-smoke.md) once.

After switching a hook URL, recover failed deliveries with `repo hook redeliver`
or `org hook redeliver`, selecting `--hook`, `--status failed`, `--since` and
`--until`. Preview with `--dry-run`; the existing `hook batch --file` accepts
`redeliver` rows for multiple targets. GitHub permits redelivery only within
three days. For an exact set, repeat `--delivery-id ID` instead of the status
and window flags; batch rows use `delivery_ids`. Preview with `--dry-run` and
stop unless the ids match the recorded set. See the
[selection and result contract](docs/specs/forge-webhooks-v1.md#hook-redeliver).

PR/MR labels `state::do-not-merge`, `do-not-merge`, and `control::hold` block
both direct merge and queue enqueue with `pr_hold_active`, independently of
repository freezes. Only authorized label removal lifts a hold; new heads and
freeze overrides do not. Labels are read completely from the provider on entry
and immediately before merge/enqueue. Read failures block with
`pr_hold_labels_unavailable`. Add custom names through `[merge].hold_labels`
in repository or user-global config; the compatibility defaults always apply.
The current provider base configuration is also read fresh at both gates,
so a PR head cannot remove its configured hold names.

For a blocked queue, see [merge-queue rescue](#merge-queue-rescue).

When the base branch requires a merge queue, ordinary `pr merge` still runs every gate.
It then enqueues the verified head with `enqueuePullRequest` instead of calling
the direct merge API, and waits for the queue to land it, bounded by
`--queue-timeout <seconds>` (default 5700: the documented 90-minute queue
check window plus five minutes of polling margin). The flag overrides the
built-in default; there is no environment or configuration setting for this
budget. A PR that is already queued or
already merged is not enqueued again, so a rerun resumes the wait. Without
`--method`, `pr merge` and `pr deliver` use the queue's method. Failures are
typed:

- `merge_queue_enqueue_rejected`: the enqueue mutation was rejected.
- `merge_queue_poll_failed`: a queue poll returned GraphQL errors.
- `merge_queue_dequeued`: the PR was closed, or stayed open with no queue
  entry through a 60-second grace. The provider can drop the entry of a PR it
  merged before the PR reads as merged, so that reading is re-read first. When
  `--queue-timeout` ends the wait inside the grace, the result is
  `merge_queue_timeout` instead.
- `merge_queue_checks_failed`: the queue reports the PR as unmergeable.
- `merge_queue_timeout` (`UNAVAILABLE 69`): observation exceeded
  `--queue-timeout`; this is not a rejection. The last poll still showed a queue
  entry, or queue membership is unknown during a transition. The final merge
  outcome is unknown. Inspect `forge-cli pr view <id>` and
  `forge-cli pr checks <id>`; the timeout detail supplies exact commands bound
  to the same repository and host. Rerun `pr merge <id>` to resume observation.
- `merge_queue_method_mismatch`: an explicit `--method` differs from the
  queue's configured method.

Use [`pr dequeue`](docs/specs/forge-merge-v1.md#pr-dequeue) to remove a
queued PR for repair, a base conflict or release ordering. Supply the full
PR head with `--expected-head` and an operator `--reason`. Preview with
`--dry-run`. Save the receipt and check the outcome before pushing a repair.

`pr review --submit-review` requires `--expected-head <sha>` and compares the
provider head before any native review mutation. Summary-only reviews keep the
pending-only ownership guard. Threaded reviews first append an immutable
`forge-cli.review-loop.v1` receipt, then create or resume the exact marked draft,
add only the missing ordered inline-comment suffix, and submit after one final
complete snapshot. Any interruption preserves the pending review; rerunning the
same command resumes it, and an already-submitted run returns idempotent success.

## Merge-queue rescue

Use this only for a blocked GitHub queue with maintainer authorization.
If the PR is queued, rescue refuses even in preview. To remove it, run
[`forge-cli pr dequeue`](docs/specs/forge-merge-v1.md#pr-dequeue) separately
with the reviewed 40-digit PR head and a non-sensitive reason. The dequeue
receipt includes that reason.

```sh
forge-cli pr dequeue 42 --expected-head "$head42" --reason "Prepare for queue rescue"
```

Stop if dequeue fails. Check the receipt for `outcome=dequeued` before
previewing rescue. GitHub can replace the entry between the head check
and removal, and the PR can rejoin the queue. Rescue never dequeues a PR.

Prepare a UTF-8 reason file outside the checkout. Preview each approved head
with the same [admission checks](docs/specs/forge-merge-v1.md#merge-queue-rescue)
used for the write. A preview grants no permission for a later invocation.

```sh
base=main
reason_file=../rescue-reason.txt
forge-cli pr merge 42 --bypass-queue --reason-file "$reason_file" \
  --expected-head "$head42" --expected-base "$base" --dry-run
```

Set each head variable to its reviewed 40-digit SHA. Supply one to five
distinct PRs in dependency order. Save the receipts outside the checkout.
Each invocation handles one PR, and the loop stops on any nonzero exit.

```sh
rescue_queue() {
  [ "$#" -ge 1 ] && [ "$#" -le 5 ] || return 64
  for item do
    forge-cli pr merge "${item%%=*}" --bypass-queue \
      --reason-file "$reason_file" --expected-head "${item#*=}" \
      --expected-base "$base" || return $?
  done
}
rescue_queue "42=$head42" "43=$head43"
```

If a request returns `rescue_outcome_unknown`, stop. Inspect `forge-cli pr
view <id>` and the base history for the expected head and merge commit
before deciding what landed. Never rerun the sequence blindly.

After the last confirmed merge, including a partial sequence, run full
validation once. Substitute the repository's workflow in the printed
template. Here the command is `forge-cli workflow dispatch ci.yml --ref main`.
Verify that the run covers the last merged commit. Rescue never dispatches it.

## Inbox discovery

`forge-cli inbox` is a read-only personal work inbox for agents, scheduled jobs,
and Alfred-style consumers:

```sh
forge-cli inbox list --format json
forge-cli inbox status --provider gitlab --gitlab-host gitlab.example.com --format json
forge-cli inbox next --limit 5 --format json
```

With no `--provider`, inbox queries GitHub and GitLab and keeps successful
provider results when another provider fails. GitLab inbox calls always pass
`--hostname <host>` to `glab api`; set `FORGE_CLI_INBOX_GITLAB_HOST` for a
default self-managed host, or use `--gitlab-host` for a per-command override.
`status` reports bounded counts, and `next` returns a ranked bounded subset
without mutating PRs, issues, merge requests, or todos.

For VPN-dependent GitLab hosts, keep daily mixed-provider usage responsive by
requiring a readiness check and bounding GitLab backend calls:

```sh
forge-cli inbox list --format json \
  --gitlab-host gitlab.example.com \
  --gitlab-vpn required \
  --gitlab-vpn-check tcp:gitlab.example.com:443 \
  --provider-timeout 20s
```

When the VPN check fails, mixed-provider mode still returns GitHub results with
a GitLab `vpn_unavailable` provider row and warning. `--provider github`
intentionally skips GitLab. `--provider gitlab` fails when GitLab is selected
but VPN-unavailable or timed out. Add `--strict-providers` for automation that
must fail any partial provider failure.

`--gitlab-vpn-check cmd:<program>` delegates readiness to a local script, and
`--gitlab-vpn-check openvpn` verifies local OpenVPN CLI/profile prerequisites
without starting or stopping VPN. OpenVPN profile paths are local-only
configuration and are redacted from JSON, warnings, issue records, docs, and
cache files. Install optional OpenVPN CLI support with `brew install openvpn`.

Successful provider reads write local cache snapshots. Stale fallback is
opt-in:

```sh
forge-cli inbox list --format json --cache-fallback --cache-max-age 30m
```

Cached fallback items are marked with `stale` metadata and the provider row
remains `ok=false`, so consumers can distinguish stale context from live data.

## Activity discovery

Personal activity commands (`activity commits`, `activity events`, and
`activity summary`) report GitHub user activity. `activity feed` is
repository/project-scoped and supports GitHub plus GitLab:

```sh
forge-cli --provider github --repo owner/name activity feed --since 2026-06-01 --format json
forge-cli --provider gitlab --repo group/project activity feed --since 2026-06-01 --format json
```

Feed rows expose common `kind` / `action` fields for scanning and keep
provider-native semantics in `provider_event_type` plus `details`, so GitHub
and GitLab event differences are preserved instead of flattened.

### Reason filter (`--kind`) vs item-type filter (`--item-type`)

`--kind` selects inbox *reasons* — why an item should appear (`review`,
`assigned`, `todo`, `authored`, `involved`). `--item-type` selects *result
classes* — pull/merge requests, issues, or all items. They are independent:

```sh
# default: all reasons, all item types
forge-cli inbox list --format json

# pull/merge requests only (skips GitHub issue searches and GitLab issue API calls)
forge-cli inbox list --item-type pr --format json

# issues only (skips PR searches; GitHub review-requested is dropped)
forge-cli inbox list --item-type issue --format json

# review-requested PRs only
forge-cli inbox list --kind review --item-type pr --format json
```

`--item-type` defaults to `all`. Dry-run output reflects the pruned query plan:

```sh
forge-cli --dry-run --format json inbox list --item-type pr
```

GitLab `todos` are classified by `target_type` (or the target URL); todos whose
target cannot be classified appear only in `--item-type all` mode.

## Label catalog operations

`forge-cli label` keeps provider labels aligned with a caller-owned YAML/JSON
catalog. The catalog remains outside `nils-cli`; `forge-cli` only validates,
audits, and applies the provider operations.

```sh
forge-cli label list --format json
forge-cli label audit --catalog manifests/forge-labels.yaml --format json
forge-cli --dry-run label ensure --catalog manifests/forge-labels.yaml --update-existing --format json
```

`label audit` reports missing catalog labels, color / description drift, and
unknown shared labels. `label ensure` creates missing labels and updates
existing color / description drift only with `--update-existing`; it never
deletes labels or renames labels by default.

`pr create` and `pr deliver` accept repeated `--label <name>` flags. Add
`--label-catalog <path> --strict-labels` when the caller wants `forge-cli` to
reject unknown, not-applicable, or mutually exclusive labels before a PR/MR is
opened.

### Latency notes

Provider adapters and independent query families run concurrently, so
default-mode latency is bounded by the slowest single backend call rather than
their sum. Identity lookup is only issued when a remaining GitLab query needs
it. Manual smoke timings (provider/network dependent, not a CI assertion):

```sh
time forge-cli --provider github --format json inbox list --limit 30
time forge-cli --provider github --format json inbox list --limit 30 --item-type pr
time forge-cli --provider gitlab --gitlab-host gitlab.example.com --format json inbox list --limit 30
time forge-cli --format json inbox list --gitlab-host gitlab.example.com --limit 30
```

Wall-clock latency depends on `gh`/`glab` and remote API responsiveness; treat
these timings as delivery evidence, not deterministic budgets.

## Search

`forge-cli search` runs free-text and reverse-reference queries the structured
`issue list` / `pr list` filters cannot express. It delegates to the provider
search primitives and builds no index. GitHub-only in v1; GitLab and Local
return a structured `provider_unsupported` error, never a silent empty result.

```sh
# Full-text issues / PRs (default --match title,body,comments), single-repo scoped
forge-cli search issues "ratelimit retry" --format json
forge-cli search prs "cache" --match title --limit 10 --format json

# Reverse reference: which issues/PRs reference this ref?
forge-cli search refs-to 123 --format json
forge-cli search refs-to owner/name#123 --format json
forge-cli search refs-to https://github.com/owner/name/pull/123 --format json

# Preview the exact backend argv without calling the provider
forge-cli --dry-run --format json search issues "term"
```

Role split: `issue list` / `pr list` filter by structured fields within one
repo, `inbox` is the personal cross-repo work queue, and `search` is full-text
(`issues` / `prs`) and reverse-reference (`refs-to`) query. The repo slug comes
from `--repo owner/name` or the detected remote. `search issues` / `search prs`
emit `cli.forge-cli.search.issues.v1` / `...search.prs.v1`; `search refs-to`
emits `cli.forge-cli.search.refs-to.v1`. Every hit is the shared `SearchItem`
(`kind`, `number`, `url`, `title`, `state`, `repo`, `matched_field`).

## Program tracker maintenance

`forge-cli issue tracker` keeps a program tracker issue consistent without
rewriting its whole body. A tracker body holds a `## Phase table` of checkbox
rows and a `## Dependency graph` section whose `mermaid` block is derived from
those rows. The row grammar is owned by the `agent-runtime-kit` repository;
`forge-cli` implements it and replays its conformance corpus.

```sh
# Report findings; any finding exits 65 and is listed under data.findings[]
forge-cli issue tracker lint 123 --format json
forge-cli issue tracker lint 123 --check-state --format json

# Print the generated Mermaid block, or write it into the issue body
forge-cli issue tracker graph 123
forge-cli issue tracker graph 123 --write --format json

# Serialize the rows (lanes, references, done flags, dependencies) as JSON
forge-cli issue tracker show owner/repo#123 --format json

# Tick one row, record the delivering PR, and post one comment
forge-cli issue tracker tick 123 --item S2 --pr owner/repo#45 \
  --comment-file note.md --format json

# Work on a local draft: no provider call
forge-cli issue tracker lint --body-file tracker.md --format json
forge-cli issue tracker graph --body-file tracker.md --write
```

- `show` reads the tracker once and lists its valid rows plus the tracker's
  `title`, `state`, and `url`; row findings are reported without failing, so a
  board still shows the lanes of an imperfect tracker.
- `lint` reports the grammar findings (`malformed-row`, `duplicate-id`,
  `unknown-dependency`, `self-dependency`, `cycle`, `stale-graph`) and
  `missing-tracking-label` when the issue lacks `workflow::tracking`.
  `--check-state` reads each referenced issue and adds `state-mismatch` for a
  row whose checkbox disagrees with its issue, and `unreadable-ref` for a
  target that does not exist or is not accessible. A throttled or
  unauthenticated provider is the command's error (exit 69), not a finding.
- The work a tracker body can ask for is bounded. A phase table with more than
  500 rows is not analysed: `lint` reports only `too-many-rows`, `graph`
  refuses with it, and `tick` refuses with `tracker_too_many_rows`.
  `--check-state` reads at most 200 distinct issues; above that it reads none
  and reports `too-many-refs`.
- `graph` refuses when the phase table has row findings, because such a table
  has no generated graph. `--write` changes only the block in the
  `## Dependency graph` section, inserts the block or the section when it is
  missing, and writes nothing when the block is already current. A body without
  a `## Phase table` section is not a tracker, so `--write` refuses it with
  `tracker_no_phase_table` instead of adding a graph to an unrelated issue.
- `tick` changes only the one row line. It refuses an unknown, duplicated, or
  malformed item, and a row that is already ticked with nothing new to record
  is a no-op that posts no comment. When the comment call fails after the row
  was written, the error is `tracker_comment_not_posted`; post the comment with
  `issue comment`.
- Every write reads the issue immediately before writing and transforms that
  fresh body, so two sessions updating different rows of one tracker do not
  overwrite each other the way a whole-body `issue edit --body-file` can. The
  providers offer no compare-and-swap, so a write that lands between the read
  and the write can still be lost.
- `--dry-run` reports the planned change without writing.

See the contract for the payload fields, error codes, and the exact write
rules.

## GitHub checks compatibility

Starting with `nils-cli` `0.17.0`, GitHub `pr checks` calls request only the
`gh 2.92.0` supported JSON fields. Required-check gates use an explicit
`gh pr checks --required` snapshot instead of the removed `isRequired` JSON
field, so `pr checks`, `pr wait-checks`, `pr merge`, and `pr deliver` share the
same compatibility path. If `gh pr checks` fails on a GitHub
`statusCheckRollup` permission traversal, `forge-cli` falls back to
`gh pr view --json headRefOid,statusCheckRollup` and returns the readable
head-SHA rollup rows instead of surfacing a backend error. If that fallback
cannot recover required-check classification, required-only snapshots fail
closed by gating every readable row and include
`github_status_rollup_requiredness_unknown_all_rows_gated` in `data.warnings[]`.

An empty rollup fails with `github_permission_denied`; App permissions are in
`docs/specs/forge-github-app-permissions-v1.md`.

## GitLab MR delivery compatibility

GitLab MR delivery uses structured API data where `glab` subcommands expose
stable API access but not stable text output:

- `pr checks <iid>` and `pr wait-checks <iid>` read `glab mr view -F json`,
  then `glab api --hostname <host> projects/<project>/pipelines/<id>/jobs` for
  job rows. This path is not blocked by `glab --version` parser ranges.
- Branch-only check snapshots without a repo/project path still use the
  `glab ci status -b <branch>` text-parser fallback and keep the `glab`
  version guard.
- `pr merge <iid>` keeps the existing clean-worktree, draft, default-branch,
  merge-method, branch-cleanup, and required-check gates, then performs the
  GitLab mutation through `glab api --method PUT .../merge` with the MR head
  `sha` when available.
- `pr deliver` inherits the same GitLab checks/wait/merge atoms; there is no
  separate GitLab macro.

## Deterministic linked-issue closeout

After a successful merge, `pr deliver` runs one more step — `issue_closeout` —
that closes every issue the PR references through a `Closes/Fixes #N` closing
keyword. GitHub records those references on the PR as `closingIssuesReferences`
(also surfaced on `pr view` as `closing_issue_refs`), and normally auto-closes
them on merge. That auto-close is **asynchronous**: it can lag the merge by more
than the few seconds a delivery flow takes to check the issue, so a post-merge
"is it closed yet?" probe frequently sees the issue still `OPEN` even though the
link is correct (sympoies/nils-cli#1052). The closeout step removes that
ambiguity by, for each still-open referenced issue, issuing one explicit,
idempotent `issue close --reason completed`. It is a determinism layer over
GitHub's eventually-consistent auto-close, not a workaround for a broken link.

- The step reports one outcome per issue: `closed` (it was open and we closed
  it), `already_closed` (GitHub's auto-close — or a manual close — already
  landed; left untouched), or `error` (the state check or close failed).
- It is **best-effort**: the merge has already landed, so a fetch/close failure
  records an `ok:false` step but never fails the delivery.
- It only ever acts on genuine closing keywords. Issue and dispatch flows
  that link issues with a non-closing `Refs #N` produce an empty
  `closingIssuesReferences`; close those issues explicitly after delivery.
- GitLab is a no-op today: `glab mr view` does not expose the closes-issues
  connection, so `closing_issue_refs` is always empty there.
- Pass `--no-issue-closeout` to skip the step entirely.

Designated-review delivery uses `pr review-handoff assign|inspect|check|surrender|recover`.
It requires a current-head published review and a reviewer-owned closed ledger;
mailbox verdicts never replace provider evidence. See the
[handoff contract](docs/specs/forge-cli-spec-v1.md#pr-review-handoff-assign--inspect--check--surrender--recover)
for assignment, writer fencing, generation-bound surrender/recovery, and privacy boundaries.

GitHub `inspect --format json` reports versioned publisher provenance for retained
handoff ledgers. See the
[publisher provenance contract](docs/specs/forge-review-state-v1.md#publisher-provenance-in-inspection-json)
for repository policy, immutable actor and App matching, and unavailable evidence.

`inspect`, `check` and `pr merge` stop with exit 69 after
`FORGE_CLI_MAX_PROVIDER_CALLS` (default 2000) provider calls
(`provider_call_budget_exhausted`), after `FORGE_CLI_MAX_PROVIDER_SECONDS`
(default 90) seconds (`provider_time_budget_exhausted`), or when GitHub's
remaining core budget is at or below `FORGE_CLI_CORE_MIN_REMAINING` (default
1000, `provider_rate_limit_low`);
see the [provider call budget](docs/specs/forge-review-state-v1.md#provider-call-budget).

`pr deliver` carries the same call ceiling and core floor, but waits for CI up
to its own `--timeout`, so it has no wall-clock cutoff.

If the assigned review publisher is unavailable, the recorded coordinator can
use `recover --reason publisher-unavailable --expected-head <sha> --expected-state
<digest>`. This audited recovery advances the generation and releases the
designated merge gate. Merge then follows the repository's non-assigned review
policy; `--review-convergence=false` permits an absent observation. Other merge
gates remain enforced. Reviewer recovery reasons still return
`designated_reviewer_unavailable`. See the
[publisher recovery runbook](docs/runbooks/unavailable-review-publisher.md).

A repository-configured handoff supervisor can recover a retired coordinator
with `--reason coordinator-retired`, `--base-sha`, `--expected-head`, and
`--expected-state`. `--coordinator-session` is optional; the stored coordinator
digest can identify its registry row. The target base branch's
`[review_handoff].supervisors` allow-list, a fresh stopped/deleted status, and
stale terminal-activity evidence are required. The allow-list accepts session
digests or stable `role:<attested-role>` entries authenticated by the session
broker. Only operator-attested roles grant supervisor authority; ordinary role
labels do not. See the [recovery runbook](docs/runbooks/retired-coordinator-recovery.md).

The transfer preserves findings and keeps review verdicts reviewer-owned.

When an automated review App configured in the user-global config still blocks
a head the designated reviewer has passed, `pr review-dismiss <id> --review-id <id> --expected-head
<sha> --reason-file <path> [--stale-head]` dismisses that one CHANGES_REQUESTED
review. The optional flag permits a review on a provider-confirmed ancestor.
It refuses human, unconfigured, unrelated-commit and wrong-state reviews, and any PR
without a designated PASS at that head. See the
[dismissal contract](docs/specs/forge-cli-spec-v1.md#pr-review-dismiss).

Approve an external contributor's GitHub Actions run after reviewing the workflow changes:

```bash
forge-cli --repo example/widget run approve 42 --pr 7 --expected-head "$EXPECTED_HEAD" --reason-file reason.txt
```

The reason file is recorded in the output and must not contain secrets. The run
and PR must match the expected head, and the run must be awaiting approval. A
repeat after the run moves on is refused with `run-not-awaiting-approval`.
GitLab is unsupported. Use `--dry-run` to check the fences without approving.

Cancel a GitHub Actions run that a newer PR push has superseded:

```bash
forge-cli --repo example/widget run cancel 42 --pr 7 --expected-head "$EXPECTED_HEAD"
```

Only a superseded run can be cancelled; the command refuses while the run is
still at the expected head. A run that already completed is a no-op, the single
cancel request is never replayed, and a failed receipt read never fails the
command. GitLab is unsupported. Use `--dry-run` to check the fences without
cancelling.

To free a runner pool, cancel a queued or waiting run at the current head with a
stated reason; the reason is posted as a comment on the PR so the author can rerun:

```bash
forge-cli --repo example/widget run cancel 42 --pr 7 --expected-head "$EXPECTED_HEAD" \
  --current-head --reason "urgent fix needs the runner"
```

An `in_progress` current-head run is refused unless `--force-running` is also given.

For fenced CI reruns and attempt/job receipts, see the
[run rerun contract](docs/specs/forge-run-rerun-v1.md).

Start one manual job of an existing GitLab pipeline. Check the target with a dry
run, then pass the commit it shows:

```bash
forge-cli --provider gitlab --repo example/widget run start-job 42 --job-name deploy-uat --dry-run
forge-cli --provider gitlab --repo example/widget run start-job 42 --job-name deploy-uat \
  --expected-head "$EXPECTED_HEAD"
```

The start request is sent at most once. On `job_start_unknown`, inspect the job
before any new start. See the
[start-job contract](docs/specs/forge-cli-spec-v1.md#run-start-job).

### Editing comments

Use `forge-cli issue comment-edit <comment-id> --body-file <path>` or
`forge-cli pr comment-edit <comment-id> --body-file <path>` to replace a
timeline comment. For GitLab, also pass `--parent <issue-or-mr-iid>`. The
provider enforces edit permissions and the response includes the edited body.
GitLab may normalize the body before saving it.

## Identity verification errors

| Error code | Exit | Meaning |
| --- | --- | --- |
| `github_rate_limited` | 69 | GitHub identity verification hit a rate limit; retry after the reported reset time. |
| `identity_actor_unavailable` | 65 | Identity lookup failed, including an HTTP 401 response. |
| `identity_actor_mismatch` | 65 | The authenticated actor differs from the selected identity. |
