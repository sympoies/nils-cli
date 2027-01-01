# forge-cli: Review transaction and handoff state

Part of the [forge-cli v1 contract](forge-cli-spec-v1.md). Shared provider
parity, naming, [lock-down rules](forge-cli-spec-v1.md#lock-down-policy),
[exit codes](forge-cli-spec-v1.md#exit-code-map), and
[configuration](forge-cli-spec-v1.md#configuration) remain in the main spec.
The [operation catalog](forge-cli-ops-v1.yaml) owns backend mappings,
validation rules, and output schema versions.

## Review risk inputs

The read-only GitHub risk reader pins the repository default branch and
reads `.forge-review-risk.toml` at that commit. A complete tree that omits
the file means the repository has no risk policy. A truncated tree, invalid
blob, malformed policy or moving tip stops classification. A configured
snapshot includes the policy commit and content digest, PR head, target
commit and merge base. Delivery and merge require the latest observation to match the live subject
and the verified policy. The switch for native review convergence controls
only native polling. Removing the policy disables new exemptions and retains
existing assignments, receipts, blockers and repair history.

Path lists contain repository-relative globs. The optional `generated_check`
string names the required CI job that rebuilds and compares each allowlisted
output against the proposed tree.
`*` and `?` match within a segment and `**` matches whole segments.
At least one pattern is required. Unknown keys and parent traversal fail.

| Key | Effect |
| --- | --- |
| `high` | Raise matching paths to high. |
| `medium` | Include ordinary implementation paths, for example `crates/*/src/**`, `completions/**` or `wrappers/**`. |
| `tests` | Low for additions with zero deletions, medium otherwise. |
| `docs` | Low for ordinary documentation, including specifications. |
| `generated` | None for outputs that CI regenerates and compares. |
| `devlog_fold`, `release_bump` | None only with an independently verified canonical change and a matching allowlist for every path. |

For ordinary changes the table order breaks ties and unmatched paths are
high. Built-in high floors cover the policy, forge configuration, workflows,
release and CI gates, credential handling, forge review and merge controls,
and session coordination and storage. Every path under `scripts/`, `.config/`
or `.cargo/` and every `build.rs` has a high floor even under a lower glob.
An explicit medium list lets maintainers review each new source subtree before
reducing its tier. A rename, mode change, executable,
symlink or submodule requires at least medium. The higher rename endpoint
wins. Production additions and deletions count once per row if either
endpoint falls outside docs, tests and generated files.

The reader checks paginated file metadata against the complete trees at the
merge base and head. It reads the PR metadata again before returning the
comparison. Incomplete pages, conflicting rename sources, mismatched blob
identities and unsupported modes invalidate the comparison.

## Operations

Find the contract by task:

- [Review transaction state and pending-review recovery](#review-transaction-state-and-pending-review-recovery)
- [Designated review handoff](#pr-review-handoff-assign--inspect--check--surrender--recover--transfer-coordinator)
- [Review-loop inspection and repair](#pr-review-loop-inspect--observe--extend--validate)
- [Pending-review delete compatibility surface](#pr-pending-review-delete-compatibility-surface)

### Review transaction state and pending-review recovery

- Threaded native reviews use the provider-visible, append-only
  `forge-cli.review-loop.v1` state chain. A record requires `schema`,
  `repository`, `pr`, `expected_head`, zero-based contiguous `generation`,
  nullable `previous_digest`, typed `payload`, and `record_digest`. A
  `review-run-receipt` payload requires `review_run_id`, portable
  `route_lenses`, `decision`, `expected_head`, `round`, `summary_digest`, and an
  ordered `inline_manifest[]` of `index`, `path`, optional line/range anchors,
  side, subject type, and normalized `body_digest`.
- Digests are lowercase SHA-256 values prefixed by `sha256:`. Their preimages
  are compact UTF-8 JSON in the declared field order. `review_run_id` binds
  repository, PR number, expected head, round, semantic route lenses, decision,
  normalized summary digest, and ordered inline manifest. A record digest also
  binds the prior record digest. Byte-identical append retries are deduplicated;
  conflicting duplicates, forks, missing/unreachable generations, target
  mismatches, malformed markers, or digest mismatches fail as
  `review_state_conflict` before native-review mutation. Encoded state markers
  are limited to 64 KiB before provider mutation, and the complete rendered
  comment body — visible text plus marker — is limited to 64 KiB before provider
  mutation. An oversized marker returns `review_state_record_too_large`; an
  oversized complete body returns `review_state_comment_too_large`.
- Provider marker grammar is versioned and deterministic:
  `<!-- forge-cli:review-state:v1 <lowercase-hex-record-json> -->`,
  `<!-- forge-cli:review-run:v1 run=<review_run_id> -->`, and
  `<!-- forge-cli:review-finding:v1 run=<review_run_id> digest=<body_digest> -->`.
  Owned markers remain in raw provider content but are removed before semantic
  body comparison and digesting. State reads retain comments authored by the
  authenticated viewer or a provider-classified `OWNER`, `MEMBER`, or
  `COLLABORATOR`. Before parsing the chain, the reader also retains otherwise
  untrusted state comments with a verified [publisher binding](#publisher-provenance-in-inspection-json)
  for the repository node ID. This applies to inspection, incremental reads and
  the merge gate. For the self-author comparison only, a terminal GitHub App
  `[bot]` suffix on the authenticated viewer is canonicalized to the comment
  author form. No other login normalization occurs. Unprivileged authors cannot
  extend the chain by copying public ledger links. Every reader applies
  the [ownership table](#excluded-ownership-markers) to excluded handoff
  and coordinator transfer markers.
- Every retained review-loop snapshot requires the fields current writers emit:
  `findings` and `extensions`, including empty collections, plus `reopen_count`
  and `threads` on each stored finding. Missing fields return
  `review_state_conflict` with the field name and a reviewer/steward recovery
  direction. Validation reads every retained ancestor; a newer current record
  cannot hide a retired ancestor. Coordinate any owner refresh before the
  reader cutover; never rewrite retained ledgers. `hard_stop` and
  `coordinator_transfer` remain optional. Outer `assignment_generation` remains
  omitted for unassigned and self-run records.
- Record encoding and comment presentation are separate. Every state comment the
  CLI posts leads with a record-specific plain-English checkpoint sentence,
  followed by the unchanged marker on its own line.
  GitHub hides HTML comments when it renders Markdown, so a marker-only body
  appears in the timeline as a blank comment under the operator's identity; the
  visible sentence prevents a confusing blank entry without exposing forge-cli's
  generation, payload-kind, or head bookkeeping to ordinary readers. A combined
  delivery outcome is appended *after* both, separated by a
  `---` rule. That ordering is load-bearing, not cosmetic: a Markdown HTML block
  opened in caller text runs until a line containing `-->`, so caller text placed
  above the notice could swallow both the notice and the marker.
- Presentation text never enters a record digest, the chain order, or the parser,
  so historical bare-marker comments and new rendered comments validate as one
  chain with no migration and no edit or deletion of existing comments. The
  chain therefore deduplicates by *record*, not by comment body: two concurrent
  sessions that compute the identical transition converge on one record even if
  their comments differ, so a divergent concurrent outcome is possible and is
  detected only for the writing session (see `review_outcome_not_posted` below).
- The visible checkpoint sentence contains only bounded public author/head,
  review-state, and next-step text. Session identities, digests, and local paths
  stay in the hidden marker and never enter the human-facing sentence.
- Receipt fields intentionally exclude authentication tokens, credentials,
  environment-variable values, local paths, and private identity/profile names.
  The durable identity route contains only portable lens names and the semantic
  decision; environment-owned routing resolves the actor outside the receipt.

#### Excluded ownership markers

Apply the first matching row after replay to each excluded `review-handoff`
or `review-coordinator-transfer` for this PR. Ignore leaves the chain unchanged.
Refuse returns `review_publisher_unavailable` (exit 69). Empty means no retained
records. An assignment is active only if the latest handoff is neither
surrendered nor returned to the coordinator. An observation alone does
not assign a reviewer. A live transfer changes only the coordinator.
Surrender and every recovery, including release and retirement, end the
assignment. The retained records still supply publisher provenance.

Both inspection modes and the initial transfer check request provenance.
The merge gate also requests it when `[review_loop]` is enabled and
`no_review::required_tip` verifies enrollment history. This includes low-tier
merges even with native review convergence disabled.

| Marker and evidence | Ordinary read | Provenance read |
| --- | --- | --- |
| Digest already retained or discarded as stale | Ignore | Ignore |
| Transfer with no author login | Refuse | Refuse |
| Empty, handoff, bound policy, unedited with an ID and no identified outsider | Refuse | Refuse |
| Empty, any other handoff | Ignore | Refuse |
| Empty, transfer, no binding or identified outsider | Ignore | Ignore |
| Empty, any other transfer | Refuse | Refuse |
| Handoff with no author login, REST identifies an outsider | Ignore | Refuse |
| REST identifies an outsider | Ignore | Ignore |
| Bound policy, valid digest or uncertain author | Refuse | Refuse |
| Handoff without an active assignment | Ignore | Refuse |
| Handoff with an active assignment, no binding, uncertain author | Ignore | Refuse |
| Transfer without a binding, uncertain author | Refuse | Refuse |
| All remaining markers | Ignore | Ignore |

Both `require` settings use this table. A binding requires the repository
node ID to match. An outsider has a usable REST identity whose actor ID
appears in neither the App pairs nor the user list. A listed actor with
a mismatched or absent App, or a listed user acting through an unlisted
App, remains unverified. Missing, malformed or duplicate rows, denied
reads and unidentified actors cannot establish outsider identity.
For an unedited non-ownership candidate with an ID, a bound policy
requires either verified attribution or an identified outsider before
replay. A listed identity with mismatched text or timestamps is unverified.

A verified record can conflict with replay even when its predecessor is
excluded, absent or unspecified. A valid digest therefore needs the same
publisher check regardless of its predecessor. An edit can identify an
outsider but cannot admit a record or prove publication.

An author is uncertain when the login is absent, matches the first retained
comment for any digest, or no retained login is available for comparison.
Login equality grants no authority. A deleted account can have a placeholder
REST identity. With an active assignment and no binding, a handoff from a
different known login leaves the review intact on both reads. Required
verification of retained records still applies independently.

#### Pending-review snapshots and recovery

- `pr pending-review inspect <id> --review <PRR_...>` emits
  `cli.forge-cli.pr.pending-review.inspect.v1`. Its complete snapshot requires
  PR/head/review identity, author, commit, raw and semantic body,
  `created_at` when supplied by the provider, and an explicit
  `inline_comment_count` in the inspect payload,
  `viewerDidAuthor`, `viewerCanDelete`, provenance, every inline comment with
  normalized body digest plus `diffSide`/`startDiffSide` and line/range anchors,
  and `snapshot_digest`.

  Every page must repeat identical review metadata and a
  stable `totalCount`; partial data, cursor loops, count mismatch, head drift,
  an aggregate above 1,000 comments, or a decoded retained snapshot above 4 MiB
  returns `review_snapshot_incomplete` instead of a partial snapshot. An
  excessive `totalCount` is rejected before another page. Provenance is
  `receipt-bound` or `unmarked`; mixed, missing,
  or digest-mismatched owned markers return `pending_review_manifest_mismatch`.
- `pr pending-review resume-submit <id> --review <PRR_...> --review-run-id
  <digest> --expected-head <sha> --expected-commit <sha> --expected-snapshot
  <digest> --decision <decision>` emits
  `cli.forge-cli.pr.pending-review.resume-submit.v2`. Version 2 makes
  `snapshot_digest` nullable and adds `snapshot_provenance` so idempotent
  recovery never claims a pending snapshot it cannot prove. It submits only an exact
  viewer-owned receipt-bound snapshot after recomputing the run id and matching
  the summary plus every immutable inline-manifest field. If that review was
  already submitted, the command reads submitted reviews and threads, verifies
  the authenticated author, same run id, review id, head, commit, decision
  state, and complete receipt-bound manifest, and returns the same successful
  envelope without another mutation. Because a submitted review cannot prove
  the caller's former pending-snapshot digest, that idempotent envelope reports
  `snapshot_digest: null` with `snapshot_provenance:
  pending-snapshot-unverified`; a live submit reports its guarded digest with
  `snapshot_provenance: pending-cas+submitted-reconciled`. Provider-null
  side/range values on a `FILE` comment are normalized away when matching a
  receipt. For a single-line `LINE` comment, GitHub's equivalent `startLine`
  encodings (omitted or equal to `line` with no distinct start side, and
  likewise for the original line) are canonicalized to omitted before snapshot
  output, receipt matching, and `snapshot_digest` calculation. Non-equal range
  starts, equal-number cross-side ranges, and all other `LINE` anchors remain
  exact. When the pending-comment response cannot establish the line sides,
  canonicalization is deferred until the exact review-thread recovery supplies
  the authoritative sides.
- `pr pending-review submit <id> --review <PRR_...> --expected-head <sha>
  --expected-commit <sha> --expected-snapshot <digest> --decision <decision>
  --confirm-unmarked-submit` emits `cli.forge-cli.pr.pending-review.submit.v1`.
  Its released v1 `snapshot_digest` remains a required string. It accepts only
  `unmarked` provenance and preserves the exact body and all inline comments
  while submitting. It never auto-adopts a unmarked draft.
- `pr pending-review discard <id> --review <PRR_...> --expected-head <sha>
  --expected-commit <sha> --expected-snapshot <digest> --confirm-discard`
  emits `cli.forge-cli.pr.pending-review.discard.v1`. It is destructive and
  requires the additional `--confirm-inline-content-loss` whenever the complete
  snapshot contains an inline comment. No normal `pr review` recovery path
  invokes discard or delete.
- Live inspect data is required for these four commands, so their current v1
  dry-run form fails with `pending_review_snapshot_required`. All mutating forms
  perform the exact head/commit/snapshot and viewer-identity checks under a
  private cross-process forge-cli lease keyed by provider, host, repository,
  PR, and authenticated viewer. Submission and deletion are immediately read
  back and succeed only when the exact submitted manifest or absence is
  reconciled; otherwise they return `pending_review_reconciliation_failed`.
  A busy or unsafe lease returns `pending_review_lease_busy` or
  `pending_review_lease_unsafe`. GitHub exposes no compare-and-swap token on
  review submission, so the lease closes races among cooperating forge-cli
  processes but cannot exclude a same-identity non-cooperating API client in
  the irreducible interval between the final read and mutation. Mismatches return `pending_review_head_changed`,
  `pending_review_commit_mismatch`, `pending_review_manifest_mismatch`,
  `pending_review_identity_mismatch`, `pending_review_pr_mismatch`, or
  `pending_review_not_found` with no mutation.

### `pr review-handoff assign` / `inspect` / `check` / `surrender` / `recover` / `transfer-coordinator`

The designated-review route is opt-in through `AGENT_REVIEWER_SESSION` or an
explicit `assign` operation. No assignment preserves the existing self-run
results, envelopes, ledger bytes, mutations, and exit codes. Live publication
and delivery read the trusted ledger to detect persisted ownership even after
a restart without the assignment environment. Assigned operations require
GitHub's trusted provider ledger; other providers fail closed when assigned.

- `test-changes <id> --expected-head <sha>` is a read-only pre-review preview
  that needs no assignment or review. It prints test-change findings and the
  declaration-bound confirmation digest; `--emit-declaration` instead prints a
  copyable Markdown section with reason placeholders. It never admits a review. See
  [test-change admission](test-change-admission-v1.md) for declarations, output
  fields, deterministic limits and recovery.
- `assign <id> --reviewer-session <session-id>[@machine] --review-author <login>
  --base-sha <sha> --expected-head <sha> --expected-state <digest|none>` records
  an explicit handover in the existing `forge-cli.review-state.v1` chain.
  Base and head must match the provider. Coordinator and reviewer must be
  different sessions. Only opaque session digests, the configured public
  native-review author, and commit SHAs reach the provider; selectors and
  machine addresses stay private. Initial assignment generation is one.
  When the provider base moves, the recorded coordinator may repeat `assign`
  for the same reviewer digest and exact public author at the current base,
  head, and retained tip without surrender. This scope refresh advances the
  assignment generation and preserves findings/history. It requires a fresh
  reviewer-owned observation and publication; old-generation writes and old
  reports never satisfy the new interval. A different reviewer or author still
  requires surrender or explicit recovery, as does reassignment at the same base.
  Validation and scope/tip checks run before persistence. A successful live
  assignment returns its verified `handoff_digest` and `state_tip_digest`.
  If the provider acknowledges a handoff write but read-back fails or does not
  expose its record, DATA 65 `review_handoff_persisted_verification_failed`
  explicitly reports `persisted: true`, the written tip in both digest fields,
  and `retryable: false`. The text message also includes the written tip.
  Inspect the current handoff before taking another action: verification is
  incomplete and a concurrent writer may already have advanced the ledger.
- Approval policy: `assign` accepts `--approval-policy <policy>` with values
  `source-pass` and `final-approval`. New assignments default to `source-pass`,
  preserving documented COMMENT-only source closure. Omission during handover
  or refresh preserves the existing policy. Source-pass records omit
  `approval_policy`; absence means `source-pass` and serialization keeps it
  omitted so current record bytes and digests remain stable. Final-approval
  records explicitly emit `approval_policy: final-approval`. Changing policy
  requires ordinary surrender/recovery and a fresh assignment interval; a base-only scope refresh
  cannot change it.

  Assigned delivery and merge enforce the persisted policy, including explicit
  merge review opt-out, until an explicit `publisher-unavailable` recovery
  releases the assignment's merge gate as described below. `final-approval` requires a canonical passing native
  `APPROVED` report on the current provider head. `check` accepts the same flag
  to demand stricter approval for that invocation; it cannot weaken the
  assignment. A source pass under a strict policy returns DATA 65,
  `designated_final_approval_required`. No natural-language hold phrases are
  interpreted. The newest admissible report still owns the verdict; an earlier
  approval cannot override a newer source-only or blocked report.
- `inspect <id> [--expected-head <sha>] [--review-author <login>]` validates the
  supplied head and any existing assignment before private mailbox handoff.

  The JSON output also reports `handoff_created_at`: the provider creation time
  (RFC 3339, UTC) of the comment holding the record named by `handoff_digest`,
  so both fields always describe the same record. It is `null` when there is no
  handoff record or its creation time cannot be read; neither the current time
  nor the tip time is ever substituted. The latest record can be a surrender or
  a return, so this is the assignment time only while that record is an
  assignment. The field is inspect-only; other operations omit it.

  Base drift returns success with `status: review-scope-changed`, the current
  provider `base_sha`, and the unchanged persisted `handoff`, `handoff_digest`,
  and exact durable `state_tip_digest`. This exposes coordinator/generation
  details for recovery without admitting stale review evidence. A surrendered handoff keeps
  `status: surrendered` even when the base has drifted. Explicit head, reviewer, and author mismatches still fail closed.
  An unassigned result is bootstrap discovery, not admission; append and verify
  the assignment before sending private evidence.
- `inspect <id> --ownership-only --format json` reads the complete ledger afresh
  with the same publisher checks. Unreadable, incomplete or untrusted handoffs
  remain errors. To check whether a session owns any open PR, compare its digest
  with both `handoff.coordinator_digest` and `handoff.reviewer_digest`. This mode
  ignores `AGENT_REVIEWER_SESSION` so a mismatch still returns both digests.
  Explicit `--expected-head` and `--review-author` checks still apply.

  The result includes `number`, current `head_sha` and the persisted `handoff`
  (including `assigned_head` and `surrendered`). An active assignment at the
  current base reports `assigned` even after the head advances or a review passes.
  The other statuses remain `surrendered`, `returned-to-coordinator`,
  `review-scope-changed` and `unassigned` (with a null handoff).
  Only this mode emits `approval_evaluated: false`. It skips approval reads
  and omits `approval` and `sync_carry_over`. The result cannot establish
  approval for `check`, delivery or merge.
- `check <id> --expected-head <sha>` requires a reviewer-owned closed observation
  after handover and a canonical native report bound to the same PR, base,
  head, and appointed author. GitHub login comparison is case-insensitive.
  Reviews are considered newest-first. A report is skipped when its single
  canonical binding identifies a different handoff retained in the verified
  chain. An empty `COMMENTED` review from the appointed author on the current
  head is also skipped after complete native body/actor readback and a bounded
  review-comment read confirms only thread replies, or no comments. Root inline
  comments retain normal report validation. Missing or mismatched provenance,
  invalid data, or a full 100-comment page returns `review_snapshot_incomplete`
  rather than treating a partial result as empty. The newest remaining appointed-author review must be
  `COMMENTED` or `APPROVED`, have a `pass` or `follow-up-pass` verdict, and
  postdate handover. A bound current-head `APPROVED` report may tie the timestamp.
  Long summaries use bounded native-body read-back with verified identity and head.
  A newer current-interval blocked or malformed report supersedes an earlier
  pass. Unbound later-generation reports and ambiguous, malformed or unknown
  bindings are not skipped.
  Admission checks the exact Reviewable reference and any full head SHA.
  A mismatch returns `awaiting_designated_review` with `field=Reviewable`.
  Specialist format failures at the current head return that code with the
  validator's reason and `cause=invalid_specialist_review_report`.
  Live designated `pr review --submit-review` binds both summary-only and
  threaded native reports to the admitted handoff record with the opaque marker
  `<!-- forge-cli:review-handoff:v1 <handoff-digest> -->`. This binding is captured
  before publication, so an old-generation report that lands after a handover
  cannot authorize the new interval even if its timestamp is newer. Every
  generation, including generation one, requires exactly one matching binding.
  Marker-less designated reports return `awaiting_designated_review` and direct
  the reviewer to republish through the current CLI. Timestamps alone never
  admit those reports.
- Base-sync carry-over: when the provider head H' is not the reviewed head H
  of the owned observation, `check` admits the existing designated PASS only
  if all of these hold:
  - H' is a commit with exactly two parents, H first and base commit B second.
  - The provider base branch name equals the `base_ref` that `assign` recorded
    from the pull request view. Every retained handoff requires `base_ref`;
    a missing field returns `review_state_conflict` before admission, including
    carry-over. It is never inferred from the current provider. A retarget never
    carries, even to a branch descending from the assigned base.
  - The assigned base and B are both ancestors of the current provider base.
    The base tip and branch name come from one provider read.
  - `git merge-tree --write-tree` of H and B is conflict-free, and its tree
    equals H'^{tree}.

  Every git fact is evaluated in a throwaway bare repository that borrows only
  the caller's object store. The caller's attributes (including merge drivers
  in the checkout or `info/attributes`), config, refs, replacement refs and
  hooks never shape the result.

  Any other case keeps the re-review refusal `awaiting_designated_review` with
  detail `sync_carry_over=<reason>`. That includes a conflicted sync, a later
  commit, a forged tree, a base parent off the target branch, a changed or
  unrecorded base branch, and objects missing locally. Hard stops, open
  findings, author binding, interval binding, and newest-report ownership still
  apply, so a newer report on H' supersedes the PASS on H.

  A live `check` appends a `review-sync-carry-over` record once (`review_url`,
  `reviewed_head`, `head`, `base_commit`, `merge_tree`) and reports it as
  `sync_carry_over`; `--dry-run` reports it without writing. Any session with
  an active assignment may record it through `check`, including the
  coordinator. The record is never trusted alone, because every admission
  recomputes it. Delivery and merge gates re-verify the carry-over and admit
  it only when that exact record is in the active interval; otherwise they
  refuse and point to `check`.

  For a carried merge, the merge payload's `review_loop.head_sha` is the
  reviewed head H. `inspect` reports the recorded carry-over for the current
  head as-is, without re-verifying it, and its `status` stays derived from
  the handoff (for example `review-scope-changed` after the base moved).
  Provider-side reviews are never changed.

  Forge-cli releases before this change fail closed when they read a ledger
  that contains the new record kind or a handoff `base_ref`. The fleet must
  run this release before the first live carry-over or assignment writes one.

#### Provider call budget

`inspect`, `check`, `pr merge` and `pr deliver` count every provider call of one
run, including REST reads, GraphQL calls and rate-limit retries; the free
rate-limit probe is not counted. The ceiling is `FORGE_CLI_MAX_PROVIDER_CALLS`
(default 2000). The call that would exceed it is not sent: the run exits 69 with
`provider_call_budget_exhausted`, detail
`calls=<n>; ceiling=<c>; env=FORGE_CLI_MAX_PROVIDER_CALLS; retryable=false`.
Every later call in that run is refused too, so a merge is never sent after the
budget runs out, and the refusal replaces any error a caller derived from the
refused call.

The same runs also have a wall-clock budget, `FORGE_CLI_MAX_PROVIDER_SECONDS`
(default 90, below the 115 s timeout delivery callers commonly use). Once it has
elapsed, the next provider call is not sent: the run exits 69 with
`provider_time_budget_exhausted`, detail
`calls=<n>; elapsed_s=<s>; budget_s=<b>; env=FORGE_CLI_MAX_PROVIDER_SECONDS; retryable=false`,
and the refusal is sticky in the same way. A call already in flight is not
interrupted, so a caller's timeout needs room for one call beyond the budget.
`pr deliver` is the exception: it waits for CI up to its own `--timeout`, so its
budget counts calls against the ceiling and the core floor but leaves the wall
clock unbounded, and a slow but healthy provider is never mistaken for an
exhausted one.

`pr merge` runs the test-change comparison once. Its pre-merge recheck re-reads
the PR subject and reuses the comparison the gate admitted when the head, base,
author and body are unchanged. `pr deliver` carries the comparison its delivery
gate admitted into the merge it drives, so a delivery runs the comparison once as
well. Once every gate has cleared, the budget stops counting: the merge, the
merge-commit read and any merge-queue wait are not counted, so a sent merge is
never reported as refused. A refusal recorded before that point still blocks the
merge.

With the rate-limit gate enabled (`FORGE_CLI_RATE_LIMIT_GATE` not `off`), the
run reads GitHub's `core` budget before its first counted `gh` call and every 50
counted calls. At or below `FORGE_CLI_CORE_MIN_REMAINING` (default 1000) it
stops before the next call with `provider_rate_limit_low` (exit 69), detail
`remaining=<n>; floor=<f>; reset=<epoch|unknown>;
env=FORGE_CLI_CORE_MIN_REMAINING; retryable=true`. It never waits: the budget is
shared by every process on the account. A missing or unreadable probe does not
block; the ceiling stays the backstop.

The budget only refuses. It never admits a review, changes a finding or skips a
gate, and commands outside this budget keep their existing behaviour.

#### Surrender and recovery

- `surrender <id> --expected-head <sha> --expected-state <digest>` is a
  reviewer-owned relinquishment at the current assignment generation. The
  exact retained ledger tip selects that generation, so surrender does not
  require `AGENT_REVIEW_ASSIGNMENT_GENERATION` in the reviewer environment.
  Review observations and publication still require that variable, using the
  generation returned by `inspect`. Surrender does not publish a review or
  authorize a verdict. A wrong public-author assignment can therefore be
  surrendered by its persisted reviewer and reassigned at the same PR head.

  Ordinary reassignment requires this explicit surrender; inspection alone
  never transfers ownership. Surrender may name the current provider head
  whether or not an observation exists, but after an advance it may name the
  assigned head only when that head belongs to the current assignment and no
  observation exists in that interval; prior-assignment observations do not
  block it, and a current-assignment observation requires naming the current
  head. The surrendered record stores the provider-head snapshot read before
  append without rechecking it there, so a second advance during append leaves
  the earlier snapshot recorded; the ledger-tip compare-and-swap still guards
  the state chain, and a later assignment must match the then-current head.
- `recover <id> --expected-head <sha> --expected-state <digest> --reason
  <reviewer-unreachable|reviewer-closed|reviewer-declined|reviewer-timeout>` is
  an explicit original-coordinator revocation that advances the assignment
  generation. The parent owns mailbox transport, bounded waits, and liveness
  evidence; the CLI never guesses reviewer availability. Surrendered or
  reviewer-revoked control fails with `designated_reviewer_unavailable`, never self-review.
  Recovery captures the current provider head/base even after base drift.
  The current recorded coordinator may assign the next generation using the
  durable `state_tip_digest` returned by recovery or fresh inspection.

  For an incorrect assignment, the current coordinator can use
  `--reason reviewer-declined`; this does not require supervisor configuration
  or `--reason coordinator-retired`. Assignment-time validation of a remote
  reviewer session's publishing author remains unavailable: the identity
  policy authenticates the calling session, not an arbitrary remote reviewer.
- `recover <id> --reason publisher-unavailable --expected-head <sha>
  --expected-state <digest>` releases an assignment whose review publisher is
  unavailable. Only the recorded coordinator may call it, using the
  same identity and head/tip CAS rules as reviewer recovery. It appends a trusted
  handoff with `returned_reason: publisher-unavailable`, advances the assignment
  generation, and captures the current provider head/base. It does not publish
  a review or create an observation.

  The latest released handoff no longer gates `pr merge`, even when its policy
  is `final-approval` or the assignment environment remains set. The repository's
  non-assigned policy applies: `--review-convergence=false` permits merge without
  an observation as for an unassigned PR. Existing observations, blocking
  findings, head/base and chain CAS, required checks, holds, threads, tasks and
  provider gates retain their ordinary enforcement. Default or enforced review
  convergence still requires its ordinary ledger evidence. Designated `check`
  and review publication remain unavailable under revoked ownership; this
  recovery grants no review verdict or self-review authority. Other recovery
  reasons and surrender retain their existing behavior. A later `assign` by the
  recorded coordinator starts a fresh generation and restores the designated gate.
  See the [publisher recovery runbook](../runbooks/unavailable-review-publisher.md).

#### Live coordinator transfer

Upgrade all readers and writers before the first transfer. Older readers
refuse the unknown `review-coordinator-transfer` kind with
`review_state_conflict`. Never rewrite a retained ledger.

For one active GitHub assignment, use `transfer-coordinator <id>
--expected-head <sha> --expected-state <tip> --to-coordinator-session <uuid>`.
Read the current provider head and ledger tip from `inspect`. A repaired head
may differ from the assigned head. A stale selector at either read returns
exit 65 and `review_state_conflict`. Inspect again before deciding to proceed.

The installed session broker must authenticate the effective coordinator.
The installed live board must be complete, at most 60 seconds old, and show
one running successor with an incarnation and one fresh, available source.
Supply its full canonical UUID. Neither the coordinator nor the reviewer
can be the successor. The command checks the same incarnation and source,
then authenticates the caller again after the final provider reads.
Environment overrides cannot supply either proof.

No supervisor membership or separate acceptance is required. A stopped
successor fails admission. After verified read-back, only the successor can
transfer, refresh scope or perform ordinary recovery. A later stop follows
the retirement rules below. The transfer grants no publication, approval or
merge authority. A dry run shows prospective ownership with the durable tip.

One trusted record advances the sequence and tip. Its digest covers
`payload.transfer.old_coordinator_digest` and `new_coordinator_digest`.
Session and machine identifiers stay private. Replay changes only
`handoff.coordinator_digest` for `inspect` and `check`. It preserves the
assignment generation, reviewer, public author, scope, policy, findings,
observations, carry-over, `handoff_digest` and inspection's `handoff_created_at`.
A bound PASS or final approval stays valid under the usual admission checks.
Newer blocking reviews still take precedence.

GitHub comment appends are not atomic. Identical records deduplicate. A unique
valid higher-generation recovery wins over a racing transfer. Competing
transfers or same-generation ledger writes fail closed. A concurrent native
publication keeps its original assignment binding. If an acknowledged append
cannot be verified, `review_handoff_persisted_verification_failed` reports
`persisted: true`, `retryable: false`, the attempted `state_tip_digest` and the
original `handoff_digest`. Never retry automatically.

If a transfer and a reviewer observation both name the same predecessor,
`inspect` and `recover` cannot select a tip. Stop both writers. Run
`forge-cli pr comments <id> --format json` to read the original comments
without replaying the ledger. Give the maintainer both comment URLs and
the attempted digests. Preserve the fork for review. If work must continue,
use a replacement PR with a fresh assignment and review. Do not edit the
records or carry approval across PRs.

The [ownership table](#excluded-ownership-markers) prevents an unverifiable
transfer linked to the retained chain under a bound policy from silently
restoring the outgoing coordinator. A matching publisher login alone cannot
authorize a transfer.

#### Coordinator takeover

- Successor takeover uses `recover <id> --reason coordinator-retired
  [--coordinator-session <recorded-session-id>[@machine]] --base-sha <current-base>
  --expected-head <current-head> --expected-state <exact-tip>`. The selector
  when supplied must hash to the recorded coordinator; otherwise the selector
  is resolved from the stored coordinator digest in fresh, complete
  session-board evidence. Only a repository-configured handoff supervisor may
  take over, as listed by `sha256:` session digest or `role:<attested-role>`
  in `[review_handoff].supervisors` at the exact provider base. The selected
  remote must match provider host/repository and its base-tracking ref must
  resolve to that base SHA, or the base must be the merge-base of the cached
  branch tip and exact PR head; invalid explicit `stale_after` refuses takeover.
  The list is
  empty by default and is never read from global configuration or the PR head.
  The supervisor must also prove at operation time that every matching
  coordinator row is stopped or deleted on one available host and that its
  `last_terminal_activity_at` is older than `[review_handoff].stale_after`
  (default `2h`). A live coordinator is refused with
  `review_coordinator_live`; absent, recent, unknown, vanished, incomplete,
  unavailable, malformed, or failed evidence is refused with
  `review_coordinator_unproven`. The supervisor identity, reason, host digest,
  terminal status, activity time, and prior coordinator digest are retained in
  the new ledger generation. Registry absence alone grants no ownership.
  The opaque source digest binds the final proof read without publishing its
  machine name. Source configuration remains owned by `agent-session`;
  `FORGE_CLI_AGENT_SESSION_BIN` selects its executable (including test adapters).
- Each retirement proof starts with `agent-session board --state all --format json`.
  If the ordinary view is truncated at 1024 rows, the proof reads
  `--state all --machine <machine>` once per listed machine. The machine views
  supply the ordinary rows, and the initial unfiltered view supplies any
  authenticated `retained_for_review` rows. The proof reads `--state live`
  across all machines last. All views must be at most 60 seconds old, agree on
  the visible machines and their availability, and each machine view must
  contain only rows from that machine. All follow-up views must be complete.
- A listed unavailable machine may still contribute closed rows. The matched
  coordinator source must be available and fresh. Any matching live or running
  row on any machine vetoes recovery, including when an explicit source was
  supplied or the supervisor attested that the row aged out. The proof repeats
  from the beginning before append. Each read is limited to 15 seconds and
  2 MiB per output stream, with 30 seconds total for each proof.
- A `role:` supervisor entry matches only `attested_role` from a fresh
  authenticated `agent-session broker identity` binding. The broker verifies
  the caller capability and current runtime incarnation; the consumer requires
  its session/incarnation to match the acting managed session. Each session
  needs its own trusted operator `--attest-role` launch or
  [attested Console root](../../../agent-session/docs/specs/console-attested-create-v1.md).
  Children cannot inherit or self-assign this provenance. Ordinary roles,
  board labels, titles and inherited initiators confer no supervisor authority.

  This uses agent-session's trusted launch boundaries and private registry.
  Code that can modify the private registry is outside that guarantee.
  Digest entries do not require a role
  binding; an exact digest match takes precedence in a mixed allow-list.
  The supervisor must remain distinct from both recorded coordinator and
  assigned reviewer, regardless of how it matches the policy.
- A `review_coordinator_unproven` refusal carries `details.prerequisite`,
  `details.retryable` and `details.next_action`; its message states the remedy.
  Policy prerequisites: `checkout_unavailable`, `remote_unavailable`,
  `remote_repository_mismatch` (pass `--remote`), `base_ref_missing` and
  `base_ref_stale` (`git fetch <remote> <base>`), `provider_base_behind_cache`
  (the provider base predates the cached branch tip and the merge-base proof
  is unavailable or differs; fetch the PR head or update the pull request branch), and `policy_config_invalid`. An empty supervisor list
  is a `review_writer_conflict` that names the missing `[review_handoff].supervisors`.
- Base drift: a provider base that is an ancestor of the cached branch tip is
  also accepted when the exact PR head merges cleanly onto the cached tip
  (`git merge-tree --write-tree`); drift that conflicts is refused with
  `provider_base_behind_cache`.
- Aged-out coordinator: `coordinator_not_on_board` names the recorded
  coordinator digest in its message and `details.recorded_coordinator`. A
  supervisor may add `--coordinator-session <recorded-session-id>@<machine>
  --board-row-aged-out` while the board still has no row for it and lists that
  machine as available and fresh (an offline source is refused); the ledger
  records `retirement_evidence.session_status` `board-row-aged-out` with the
  attestation time and the supervisor digest, re-verified at append.
- Lifecycle prerequisites: `session_board_unavailable`, `session_board_incomplete`,
  `session_board_over_cap` (a machine view or the final live view exceeded 1024
  rows, with `retryable: false`),
  `coordinator_not_on_board`, `coordinator_source_ambiguous`,
  `coordinator_source_selector_mismatch` (correct or omit the `@machine`
  selector), `lifecycle_source_unavailable`, `coordinator_not_terminal`,
  `terminal_activity_missing` and `coordinator_not_stale`.
- Only the session-board operator can supply a retained row's missing
  `last_terminal_activity_at`. Recovery requires that timestamp from the board.
  A coordinator deleted or archived by the current `agent-session` retains
  observed terminal activity, or its close time when no exit was observed, as
  `last_terminal_activity_at`. A configured supervisor can take over once
  `stale_after` has elapsed; historical rows may still lack that evidence.
- Current-producer fixture acceptance lives in
  `tests/integration/pr_review_handoff/retired_coordinator/deleted_producer.rs`.
  It pins both workspace binaries through `nils-test-support`, creates isolated
  never-launched session metadata and a synthetic handoff, then runs the actual
  `agent-session delete` and `board` commands. The executable adapter passes
  producer output unchanged to recovery. A fresh refusal leaves the provider
  ledger unchanged; after real elapsed time exceeds the minimum supported
  `stale_after = "60s"`, a distinct allowlisted supervisor recovers a durable
  tip and assigns a new reviewer, inspected at the exact head/base/tip. The
  retained row and terminal timestamp stay unchanged throughout.
- Safe coordinator rotation: transfer retained handoffs before deleting the
  old coordinator session. Return or reassign reviewer intervals while the
  coordinator is available. For coordinator ownership transfer, stop the old
  coordinator while retaining its authoritative board evidence, wait for
  `stale_after`, then have a configured distinct supervisor recover and assign
  using the exact head/base/tip. Inspect the durable successor assignment before
  deleting the old session. Reviewer-only recovery or reassignment leaves
  coordinator ownership unchanged. Supervisor takeover after deletion is a
  fallback when the retained row still proves terminal activity.
- Historical missing or vanished evidence remains refused. Do not invent a
  terminal timestamp, substitute unrelated activity, or edit retained records.
  When authoritative evidence is unavailable, the owner can consider a
  replacement PR through the bounded
  [`pr create --supersedes <old-pr>` contract](forge-cli-spec-v1.md#test_first--test-first-evidence-gate).
  Where that contract applies, it verifies the original test-first record at
  the old provider head, requires the new head to contain it with only default
  branch merges or commits, and requires the patch against the default branch
  to remain unchanged. A replacement starts its own handoff and review; old
  findings, authority and evidence remain attached to the original PR. If those
  prerequisites cannot be proved, supersede also refuses; missing historical
  authority remains unresolved rather than becoming automatic takeover.
- Takeover appends a handoff recovery with `coordinator_transfer` containing
  `old_coordinator_digest`, `new_coordinator_digest`, `lifecycle_source_digest`,
  `reason` (`coordinator-retired`), `supervisor_digest`, optional
  `supervisor_attestation` (`role` and `binding_digest` of the complete
  authenticated session/incarnation launch binding), and `retirement_evidence` (`machine_digest`, `session_status`,
  `last_activity_at`, and `stale_after_seconds`). This optional field is omitted on ordinary records,
  preserving their existing digest bytes. The assignment generation advances,
  the current head/base are captured, reviewer identity and public author stay
  fixed, and every inherited finding/history record remains attached. Takeover
  revokes the old review interval; it does not authorize a verdict. The
  successor may then `assign` normally; the reviewer must append a fresh owned
  observation. Coordinator publication remains prohibited.
- Takeover requires exact provider head/base and the caller's retained ledger
  tip, including `--dry-run`. Before a live append, the CLI rereads tip,
  ownership, session lifecycle, and provider head/base. Role authorization is
  reauthenticated and must match the retained attestation before append. A recovery racing an
  old-generation reviewer write follows the existing recovery-wins rule;
  competing takeovers fail closed. Dry-run emits prospective transfer metadata
  without a provider write or refreshed durable tip.
- Assignment mutations require the caller's retained exact ledger tip; they
  never refresh it to hide a competing writer. Every operation emits
  `cli.forge-cli.pr.review-handoff.v1` with `number`, `url`, `head_sha`,
  `base_sha`, `state_tip_digest`, `handoff_digest`, `handoff`, and `status`.
  Nonempty `ignored_stale_records` reports records superseded by recovery.
  `--dry-run` performs read-only admission and reports prospective ownership
  while retaining the observed durable tip.
  Before assignment or recovery appends, tip/ownership and provider head/base
  are reread. Surrender can retain a stale base so the reviewer can relinquish
  the old interval after integration.
- Approval output: every handoff operation also emits effective
  `approval_policy` (`source-pass` or `final-approval`). Successful `check` and
  publication-admitted `inspect`
  retain `status: reviewed` for compatibility and add `approval`: `state`
  is `source-passed` or `finally-approved`; `review_id`, `review_url`,
  `review_author`, `native_state`, and `reviewed_head` identify the selected
  native report. `finally-approved` requires `APPROVED` on the current head.
  Approval carried from an older head across a verified base sync remains
  source closure and cannot satisfy `final-approval`.

  By default, active unchanged-base `inspect` uses the same publication admission and
  persisted policy as `check`, exposing `status: reviewed` and `approval` even
  when the owned observation has no findings. Missing or inadmissible reports
  and unmet policy retain `awaiting-designated-review` without `approval`;
  provider and incomplete snapshot errors remain failures. Inspection never
  appends a ledger record. Other operations omit `approval`.
  Consumers requiring final approval must select the strict policy or inspect
  `approval.state`; existing `status: reviewed` alone does not mean final
  delivery approval. Independent delivery checks still apply.

`AGENT_SESSION_ID` fences the invoking session; routing metadata does not grant
provider authorization. Reviewer appends and native publication also require
`AGENT_REVIEW_ASSIGNMENT_GENERATION` equal to the retained assignment generation.
The final append rereads ownership, generation, tip, and head. If recovery or a
same-reviewer scope refresh races an old-generation write and both reach the
provider, the unique higher-generation interval wins; stale children and
descendants are ignored and reported, never
silently merged. Other competing children still fail closed. A repair before
the first designated observation is rejected as `review_repair_unobserved`.
The first owned observation appends even at an unchanged head and preserves
inherited findings and history. Reassignment requires a fresh owned observation.

Live assigned `pr deliver`, including `--no-merge`, returns
`awaiting_designated_review` after creating/adopting the PR and checking CI,
before ready/merge. Its failure envelope retains PR URL/number. A delivery
`--dry-run` is a local command preview; use `review-handoff check` for readiness
proof. Assigned merge preview and live merge use the same gate. Live delivery,
merge, and publication detect persisted assignment with the environment absent.
Mailbox `pass`, stale publication, missing handoff, open findings, and unavailable
reviewers cannot satisfy admission. Existing convergence and merge gates remain.

Designated publication admission additionally enforces
[test-change declarations and independent reviewer confirmation](test-change-admission-v1.md)
for deleted tests, assertion changes and new skips in the PR comparison.

#### Publisher provenance in inspection JSON

A selected `github_app` credential and its profile can opt into
`comment_write` to append records via
`POST repos/{owner}/{repo}/issues/{number}/comments` on the selected repository.
This operation allows neither editing records nor submitting reviews.
Assignment reads use `api_read` and an independent read token. The comment
token requests only `issues: write` for that repository. A throttled append
returns the rate-limit error without queueing the record.

Upgrade every host that reads the identity policy before adding `comment_write`.
Older versions reject the entire policy. Configure publisher pairs separately
so other readers can verify records regardless of the App's association.

For read-only GitHub App inspection, install the App on the target repository
and select an `api_read` profile. Grant **Pull requests: read** for the PR,
[reviews](https://docs.github.com/en/rest/pulls/reviews#list-reviews-for-a-pull-request)
and [issue comments](https://docs.github.com/en/rest/issues/comments#list-issue-comments),
**Issues: read** for linked issue data and **Contents: read** for
[file comparisons](https://docs.github.com/en/rest/repos/contents#get-repository-content)
during review validation. Inspection never writes or switches to a
`read_fallback` principal.

A publisher can see its own comments even when its association is `NONE` or
`CONTRIBUTOR`. To verify these records from a different identity, configure
[`review_handoff_publishers`](../../../nils-common/docs/specs/forge-identity-policy-v1.md#github-review-handoff-publishers)
in the reader's installed policy for the exact host and repository. Pin the
repository node ID. When the reader cannot see an author's trusted association,
list the verified direct user's numeric ID in `user_actor_ids`. For comments
published through an App, configure the exact actor and App ID pair in `allow`.
These bindings require no organization Members permission or collaborator
lookup. The reader's App ID alone cannot identify a publisher. Adding or
removing a `user_actor_ids` entry follows the
[rollout order rule](../../../nils-common/docs/specs/forge-identity-policy-v1.md#github-review-handoff-publishers)
in the publisher section of the identity policy.

Check `ok` before reading `data.status`. A complete read with no handoff
returns `unassigned`. Both of these errors exit 69 with `ok: false` and no
assignment data. Neither adds a successful status.

- `review_ledger_unavailable` means the comment read failed or was incomplete,
  including a mismatch between readable comments and GraphQL `totalCount`.
- `review_publisher_unavailable` means inspection could not establish
  ownership or verify a required publisher. Check the publisher policy
  and access to the matching unedited REST comments.

For a retained GitHub handoff, `pr review-handoff inspect --format json`
returns `data.publisher_provenance` with
`schema_version: forge-cli.review-handoff-publisher.v1`. It includes the
canonical `repository` (host and owner/repository), its GraphQL
`repository_id` (null when unavailable), and `records` in validated
ledger order. The evidence is outside of the ledger bytes and digests.

Each row contains `record_digest`, `comment_id` (the numeric GitHub issue
comment ID or null), and `publisher` (`available` or `unavailable`).
The reader matches the selected comment by numeric ID, creation time and
unedited body against the GitHub REST list of comments on that same pull
request. The first selected copy supplies each retained digest's evidence.
A later copy cannot replace it. Scope must agree across the ledger pages.
The repository node ID must match the installed repository policy. A login,
author association or the viewing identity cannot establish publisher
provenance. Unavailable rows omit `actor_id`, `app_id` and `installation_basis`.

For direct user publication, REST must return `user.type` of `User`, a
`user.id` in `user_actor_ids` and explicit null `performed_via_github_app`.
Available user rows expose `actor_id` and `actor_type` of `User` and omit
`app_id` and `installation_basis`.

For App publication, REST `user.id` and `performed_via_github_app.id` must
match one allowed pair. Available App rows expose `actor_id`, `app_id`, an
optional `actor_type` for GitHub's `Bot` or `User` types, and an
`installation_basis` object with `kind: app_id_and_repository_owner`, `app_id` and
`repository_owner_id` (the owner node ID). GitHub scopes an App installation
to an account even when several repositories are granted access. The basis
describes that scope using the observed owner. The publishing installation's
historical ID remains unavailable, including after reinstallation or a repo
transfer. Every row reports `installation_id: null` and
`installation_status: unavailable`.
[GitHub Apps documentation](https://docs.github.com/en/apps/creating-github-apps/writing-code-for-a-github-app/building-ci-checks-with-a-github-app#authenticating-as-an-installation)

A read-only client can compare these IDs with its installed repository
allowlist and correlate the ordered `record_digest` rows with
`handoff_digest` and `state_tip_digest`. Compare `head_sha`, `status`,
and `handoff.assignment_generation` for the same current head. Inspection
performs reads only and omits comment bodies, credentials, and raw provider
responses.

Existing digest, head, scope, generation, and designated review
proof checks still apply. Inspection omits the evidence block when the ledger
has no retained handoff. With default policy an unavailable provenance row
for an independently trusted record preserves the inspection result. If the
repository's trusted identity policy requires verified publishers, the shared
reader returns `review_publisher_unavailable` (exit 69) for an unverifiable
retained record.
[Forge identity policy](../../../nils-common/docs/specs/forge-identity-policy-v1.md#github-review-handoff-publishers)

### Delivery exceptions and quick review

A low observation records one quick review at round zero. An actual repair
head consumes its one repair. A retry on the same head costs nothing. A
verified content-neutral rebase keeps the round, the effective risk floor
and existing stop receipts. Unresolved blockers still prevent merge. The
existing approved extension can add one repair. A raise to medium or high
restores the ordinary budget and keeps approved increments before counting the
repair. A new budget stop records the resolved cap. Rebase, supersession,
acceptance and correction receipts preserve their source budget. An ordinary
observation establishes or raises the tier. The no-progress limit stays at two.

`pr deliver --no-review` requests an explicit, owner-attributed observation.
It requires an authenticated same-repository PR author with write permission,
an empty validated history, an exact head on the trusted default base, and
a nonempty set of successful required checks. Each path must be a regular
file covered by the trusted policy. Renames and mode changes fail admission.
Generated output needs the named required comparison job. Release bumps
and devlog folds need exact reproduction by the base detector. See
[merge admission](forge-merge-v1.md#review-exceptions).

The observation digest binds the authenticated writer digest, category, policy,
base, merge base and head. An identical retry reuses its receipt. The reader
requires an unedited provider comment by the recorded principal. Delivery
and both provider merge routes verify the comparison and required checks again.
The explicit request grants no authority over holds, assignments or findings.

An ordinary review of generated output uses the same review gates as other
reviewed changes. An unchanged policy digest and verified comparison preserve
the tier when the default branch advances. An independently verified, recorded
base-sync carry-over can bind the tier to a new head. An explicit exemption
remains bound to the exact default commit, base and head recorded for it.
Ordinary `pr deliver --no-merge` can return after green checks before a new
review observation exists.

### `pr review-loop inspect` / `observe` / `extend` / `validate`

On a configured repository, `observe` binds the comparison and trusted default
branch policy to the immutable record. The optional `tier` object contains the
calculated and effective tiers, reason, production-line count, policy commit and
digest, base and merge base. The highest effective tier persists across repairs,
reassignment and recovery. The author or active designated reviewer can use
`--raise-tier low|medium|high` above that floor. The record binds the actor digest
and role. An identical retry consumes no round. `inspect` reports the latest
evidence. Policy-free observations omit the field from both the marker and its
digest input.

#### Tier budgets and approval authority

The repository may enable tier budgets by adding `[review_loop]` to
`.forge-cli.toml` after upgrading every ledger reader and writer. The reader
verifies both this file and the risk policy at the same provider default-branch
commit. A missing risk policy disables the section. Neither a local checkout
nor a global config supplies approvals. An invalid section, unknown key, missing
list, empty list or invalid selector fails with `review_loop_policy_invalid`.

The first actual review decides enrollment. It records `tier.review_loop: true`
when enabled. Assignments and verified no-review exemptions leave this
decision open. After an exemption the first ordinary review starts at round
zero with its own budget. The exemption stays in the ledger at its original
head. A PR first reviewed before activation keeps its original rules.

Removing the section restores the ordinary rules and preserves stops, receipts
and enrollment history. Restoring the section reactivates enrolled reviews
without reducing an existing budget.

| Highest tier | Initial repair limit | Required approver |
| --- | ---: | --- |
| Low | 1 | Lead or maintainer |
| Medium | 1 | Lead or maintainer |
| High | 2 | Maintainer |

Genesis is round zero. An ordinary review of generated output starts at one
repair even if the calculated tier is `none`. A verified no-review exception
is separate. A raise to high allows two repairs in total plus approved extra
rounds. On an enrolled PR a signed fast-forward replacement keeps the stop
and records the new head's tier even while the approval section is absent.
The no-progress limit starts at two for every tier. An open blocker on the last
permitted repair records the reviewed round and a durable stop together.
A clean last repair can converge. Inspect the recorded tier, state budget and
`required_approver` before requesting another round.

For both `extend` and terminal risk acceptance, classify the current PR head
under the current default-branch policy. The higher of this classification
and the recorded maximum determines who can approve. Provider association,
exact marker, freshness and single-use checks still apply. `high_approvers` covers every tier. `medium_approvers`
also covers low. Each list accepts the following selectors.

- `login:` matches the provider approval comment author only if the login
  differs from the PR author and every assigned review author, ignoring case.
  Before activation, verify each listed login is independent and never used
  for agent posts. Other account sharing cannot be detected.
- `role:` matches the acting session's broker-attested role.
- `sha256:` matches the digest of the broker-authenticated session ID.

On an enrolled PR, an assigned reviewer cannot approve an extension or
acceptance. Check every earlier assignment, including returned,
surrendered and replaced assignments, even if the reviewer recorded nothing.
For `role:` and `sha256:` compare the session digest with each reviewer
digest. For `login:` compare the login with each review author, ignoring
case. Ask another approver or the maintainer to approve. Replay and both
merge routes check only assignments preceding each grant. Assigning the
approver as reviewer later leaves that grant valid.

For a login approval the designated reviewer still runs the command when
assigned. A matching role or session digest lets a distinct approver record
only the exact extension or terminal acceptance. Use the active assignment
generation. The approver cannot attach an outcome, change the assignment,
review the repair or publish the review through this permission.

After reassignment a session approver can act before the successor reviews
only if the PR still points at the stopped head. The approver must supply
the current assignment generation. Obtain a fresh proposal bound to the
current chain tip. Run `inspect` for the extension or `observe --dry-run`
for acceptance, keeping `stopped_record` set to the latest stopped
review-loop record. An earlier approval cannot follow the handoff.

On an enrolled chain, a record granting an extension or acceptance never
counts as an observation, even when the assigned reviewer records a login
approval. The successor must record an observation before publishing a
review. A later observation can retain the existing extension receipts.

A session ID from the environment alone grants no authority.
`review_tier_approval_required` names the tier and required role and leaves
the ledger unchanged.

Every open blocking row must supply nonblank string fields `input_or_state`
and `wrong_result`. For a merged finding these belong on `primary`. Retain
them on open rows in proof inventories too. Missing or malformed evidence
fails with `review_finding_evidence_invalid` before any write. Offline
`validate` cannot decide repository activation. Use `observe --dry-run`
to check the findings against the PR and its policy.

#### Approval trust boundary

The session identity check protects against selecting a different identity
broker through flags or environment settings. For approval only, the CLI resolves its
own executable and invokes the adjacent installed `agent-session` directly.
A missing broker refuses session authority. Neither `PATH` nor
`FORGE_IDENTITY_AGENT_SESSION_BIN` selects this program. Other identity
lookups retain their existing behavior.

On enrolled PRs each extension and acceptance binds a `grant` to the
receipt's proposal digest and approval URL. It records the highest tier,
matched selector, approver digest and policy commit. During rollback a
null selector records ordinary association-based approval at a commit
without an active section. The ledger reader checks budget changes, tier,
grant structure and single use. A signed replacement keeps the counters
and the higher tier governs the next approval.

Before a new observation or extension and on both merge routes the CLI
reads prior approval comments again. It checks their target, association,
freshness and exact marker, then checks the recorded selector against
the policy at the grant commit. This also applies after section removal.
An identical acceptance retry remains a read-only operation. Unavailable
evidence blocks admission.

The broker authenticates a session at write time. Replay can check the
recorded grant but cannot authenticate a past session again. The ledger
continues to trust repository members' markers and respects configured
publisher enforcement. A member fabricating a marker by hand or a process
replacing installed executables is outside this boundary.

#### Enrollment and tier checks at merge

Direct merge and queue admission use the merging process's own provider
reads. The writer can select its own executable, host, proxy and configuration.
Its checks give early feedback. Enforcement assumes a trusted merge process
and provider connection. Substitution in that process and direct provider
merges are outside this boundary.

With the review loop active, a PR marked unenrolled must have a first
review strictly before activation. Assignments, grants and no-review
receipts do not start a review. The CLI compares the provider's comment
creation time with the earliest publication of the section on the default
branch. It walks GitHub repository activity back through force pushes,
deletions and recreations, checking the configuration at published tips.
Removing and restoring the section does not reset that date. Commit author
and committer dates cannot establish publication. A later review fails with
`review_enrollment_mismatch`. A tie, missing timestamp, incomplete history,
unsupported provider history or failed read blocks admission with
`review_enrollment_unverifiable`. Retry transient failures such as rate limits
or timeouts once complete evidence is available.

For enrolled PRs each recorded policy commit and comparison base must have
been published during the interval from the previous record to this one.
The first interval starts at PR creation. This allows the branch to advance
between the writer's check and its append. The CLI checks the historical
comparison against both trees and classifies the head under that policy.
A missing tier on an observation or signed replacement requires evidence of
a missing risk policy in that interval. When an observation records a policy
commit, its enrollment flag must match the section at that commit. The final
check reads the target branch and SHA together. A different branch requires
fresh history even when its SHA is unchanged.

A grant's policy window starts at approval, and its tier must cover both the
prior floor and its own comparison.
An out-of-window policy or base fails with `review_policy_window_mismatch`.
An inconsistent tier fails with `review_tier_understated`.

Publication at the record timestamp cannot prove a recorded commit was
already available. When the target differs from the default branch, a
tierless rebase leaves the policy unbound and a grant leaves the base
unbound. Risk must cover every possible tip of the unbound branch, including
tips replaced at the start of the window or published at its end.

A rebase without a recorded tier still contributes its independently
calculated risk to subsequent approvals. If a later ordinary observation
has yet to cover this floor, `review_tier_observation_required` calls for
a fresh observation on the current head. Raise the tier if needed.
This cannot repair a grant already made below the floor.

With the section absent the CLI makes no additional history reads. Existing
enrollment and grant replay continue through rollback. Merge verification
never changes ledger records or their digests.

#### Review depth and reverse checks

While part B is active, an enrolled medium or high PR needs a review
by its assigned reviewer. Supply `review` beside `findings` on an ordinary
observation. A findings array can update the budget and finding history,
but makes no claim about review depth. Approval grants, corrections,
supersessions and rebase receipts cannot supply a new review.

The first review covers the provider merge base through the exact head.
For a repair use `"scope": "repair_diff"`, set `base` to the last reviewed
head and set `head` to the new revision. A repair requires a preceding
full review and the same merge base. Identical retries keep their original
range. A missing anchor or wrong endpoint fails with `review_scope_invalid`.
Review the full comparison again when its merge base changes.

The following high-tier example uses placeholders for the two commit IDs.
Medium needs only the scope and revisions. For high, the reviewer can
record the reverse check with either the full review or a later repair.

```json
{
  "findings": [],
  "review": {
    "scope": "full",
    "base": "<merge base>",
    "head": "<reviewed head>",
    "reverse_check": {
      "test": "cargo test empty_queue",
      "observed_failure": "empty_queue panicked when the queue was empty",
      "production_files": ["src/queue.rs", "src/worker.rs"],
      "test_file": "tests/queue.rs"
    }
  }
}
```

The installed session broker must authenticate the assigned reviewer.
The ledger binds the reviewer digest, assignment generation, comparison
and any reverse evidence into the record digest. A missing binding fails
with `review_writer_required`. A conflicting writer or generation still
fails under the handoff rules.

The complete comparison determines the high-tier evidence. Both merge
routes check it independently, including both endpoints of a rename.

- **Production changed.** List each undone production path once in
  `production_files`. The failing test must match the test policy and may
  predate the PR. To undo a deletion, restore the file from the merge base.
  The ledger records its mode and blob in `deleted` and verifies absence at
  the reviewed head. The old name of a rename works the same way.
- **Only non-production files changed and a changed test remains.** Break
  the production behavior covered by that test. Name the one existing
  production file in `production_files` and the changed test in `test_file`.
  The ledger records `test_only` and binds both modes and blobs at the head.
- **Neither production nor a surviving test changed.** Omit `reverse_check`.
  The assigned review still covers the whole PR through the full review and
  any repairs. The tool derives `reverse_exemption` from the comparison.
  Each deleted test file requires one entry in `review.deleted_tests`.
  Name its tests and either identify remaining coverage or attest that the
  behavior was removed. Missing, blank, duplicate or extra file entries fail.

```json
{
  "deleted_tests": [
    {"path": "tests/queue.rs", "tests": ["empty_queue"], "reason": {"covered_by": "queue_boundaries"}},
    {"path": "tests/legacy.rs", "tests": ["old_format"], "reason": "behavior_removed"}
  ]
}
```

Reverse checks classify each path at both the merge base and head. A rename
classifies the old name with its base mode and the new name with its head
mode. These rules leave tier classification and production line counts
unchanged. Policy globs are case-sensitive. Reserved names, directories,
prefixes and configuration suffixes ignore ASCII case.

- Reserved tool inputs, including workflows, gate settings and the tier
  policy, are production. So are unclassified paths and paths that are
  symlinks or gitlinks on either side.
- Otherwise a regular file matching `tests` is a test, including an executable
  or a `.txt` file. The assigned reviewer judges whether the production code
  named in a test-only check is what the changed test covers.
- Of the remaining paths, only `docs` or `generated` matches ending in
  `.md`, `.rst` or `.adoc` can be documents. Every existing side must have
  mode `100644`. Exclude `AGENTS*.md`, `CLAUDE*.md`, `GEMINI*.md`, `SKILL.md`
  and `copilot-instructions.md` at any depth. Exclude paths with any directory
  starting with a dot or named `scripts` or `release`. All other paths,
  including ambiguous `.txt` inputs, are production.

Names alone cannot identify Markdown used as tool input. Repositories must
keep such files, including Markdown that supplies executable examples to CI,
out of their `docs` and `generated` patterns.

The reviewer attests what was undone, which assertion failed and the
coverage of deleted tests. The CLI checks the paths, modes and contents
without executing a supplied command. Symlinks and gitlinks cannot supply
regular-file evidence. A required check also needs a readable regular test
at the head. Invalid claims fail with `review_reverse_check_invalid`.
All fields are public.

#### Merged PR statistics

`pr review-loop stats --limit 100` reads recent merged PRs. For a fixed cohort,
supply `--pr 7,9` instead. Each PR contributes once. Repair rounds come from
durable state and each distinct stop proposal counts once. Missing chains have
unknown rounds, while a validated genesis has zero. Failed reads and invalid
chains appear as unavailable.

The report counts `reverse_check_exemptions` once per merged PR whose
last assigned review recorded one. Its row has `reverse_check_exempt` set.

Use `--format json` for per-PR rows and coverage. `by_tier` aggregates
recorded tiers and `replayed_by_tier` aggregates historical classifications.
`review_seconds` measures elapsed provider time from first to last ordinary
review observation, excluding grants, exemptions and administrative receipts.
One observation yields zero seconds. Missing times yield null and count
toward `review_time_unavailable`. `stops_by_day` uses each proposal's first
UTC day. `undated_stops` preserves the count when that timestamp is missing.
Each tier also counts PRs with unknown rounds in `rounds_unavailable`.
For the 14-day follow-up audit, inspect the selected PRs for later fixes
or reversions. The ledger has no causal links to those changes.

`--replay` measures untiered comparisons against a built-in sample rubric.
It records the rubric digest in the report and applies no admission exceptions.
Replay uses the provider comparison available at measurement time. It never
writes back or replaces a recorded tier.

#### Review observations and extensions

- These GitHub-only commands make the repair/re-review loop resumable from the
  append-only `forge-cli.review-loop.v1` chain. `inspect <id>` validates the
  complete chain and emits its typed latest state. `observe <id>
  --expected-head <sha> --findings-file <path> [--expected-state <digest>]
  [--body <text> | --body-file <path>]`
  accepts either a delivery-mode `review-specialists merge` envelope or a
  finding-observation array, evaluates one deterministic transition, and uses
  both the exact PR head and state tip as compare-and-swap inputs.
- `observe --preflight` runs the non-short-circuiting verdict sweep `--dry-run`
  reports, in front of the live append, and stops with `review_preflight_failed`
  naming every failing rule rather than the first. It exists so one call can do
  what a caller otherwise writes as a `--dry-run` call, a `preflight_ok`
  assertion, and a live call; the provider reads are the same ones that sequence
  already paid for. Under `--dry-run` it adds nothing, because the dry run is
  the sweep. `--preflight` with `--body-file -` is refused as
  `review_preflight_body_not_replayable` before the first provider call: the
  sweep and the append each read the body once, so a piped body would be
  validated in one and submitted in the other.
- `observe --auto-state` reads the current chain tip and compare-and-swaps
  against it, instead of being handed one with `--expected-state` (the two
  conflict). It is deliberately the weaker of the two, and the difference is not
  ergonomic: `--expected-state` is a claim about a tip the caller *already saw*,
  which is what catches a resumed shell reusing genesis state, and no
  self-read can reconstruct that claim. Use `--auto-state` for the genesis
  observation, where the tip is read fresh anyway and there is nothing earlier to
  assert; keep `--expected-state` for a closing observation made against the
  digest an earlier append returned. With `--preflight` the tip is read twice,
  and a move in between fails as `review_state_tip_moved` naming both digests —
  never a silent re-read, because the transition was computed against the chain
  the sweep read and a moved tip makes that computation stale.
- `observe --body <text>` / `--body-file <path>` (`-` reads stdin; mutually
  exclusive) posts a human-readable delivery outcome in the SAME provider comment
  as the appended ledger record, replacing a separate final outcome comment.
  Every rule on the body runs before the first provider call, so a dry run
  returns the same verdict a live run would and a rejected body costs no provider
  round trip. The body must be non-empty, within the comment-body limit
  (`review_state_comment_too_large`), free of any HTML comment
  (`review_state_comment_invalid` — a review-state marker of its own would shadow
  this record because the parser takes the first marker in a body, and an
  unterminated `<!--` would hide the visible label), and held to the same
  portability rules as a review comment (`local_path_present`,
  `markdown_escaped_control`). Those portability rules are the shared
  provider-payload guard, which is pattern-based and allowlisted; the outcome body
  is operator-attested text, not a machine-derived receipt field, so the stronger
  "review state excludes local paths" clause above is not a guarantee about it.
  `--body-file -` consumes stdin once, so a dry-run-then-live sequence must not
  share a piped body.
- Because the outcome rides the append, it inherits the append's idempotency: an
  unchanged observation appends nothing, so a supplied outcome is either already
  present on the pull request from the earlier attempt — reported as
  `outcome_posted: true` with `appended: false` — or would be silently dropped,
  which fails closed as `review_outcome_not_posted` instead. An identical retry
  therefore cannot create a duplicate outcome or ledger comment, and cannot lose
  one either. `outcome_posted` is never inferred from the flag: it is set only
  after a post-write read-back confirms a privileged comment carrying both this
  record's marker and this outcome, and a durable record whose outcome is not
  visible fails as `review_outcome_not_posted`. A durable hard-stop receipt is
  always appended without an outcome body.
- Applicability is narrow and deliberate. The combined form fits a caller whose
  delivery outcome is decided once and never revised, because a ledger record is
  immutable and an append is conditional: an unchanged observation has no append
  to carry a revised outcome. It does NOT fit a workflow whose outcome must be
  posted after repairs and refreshed on retry — there the outcome is a mutable
  artifact and the ledger is not, so welding them either fails closed, appends a
  semantically empty generation per refresh, or leaves a stale outcome beside a
  newer one. `agent-runtime-kit`'s delivery skills are in that second category:
  their posting-order contract requires the disposition to post last and to be
  refreshed on merge-convergence retries, so they keep the outcome as its own
  comment by design. They still benefit from the visible checkpoint sentence above,
  which is what stops a ledger comment from rendering blank. Do not adopt the
  combined form in a workflow without first checking that its outcome is
  single-shot.

#### Findings and corrections

- Observation-array rows may include `status` or `disposition` with `open`,
  `fixed`, `accepted`, `preference`, or `follow-up`. Terminal dispositions are
  durable and non-blocking. Every new-head observation must include each
  previously open identity; omissions fail as `review_observation_incomplete`
  with all missing identities and leave the ledger unchanged. Changing an open
  finding's blocking bit on the same head still fails closed.
- Ordinary observations support delta input: omitted terminal findings retain
  their recorded dispositions and lifecycle metadata. Every previously open
  finding must be included, on both unchanged and new heads. Full-set input may
  reassert an already `fixed` finding at the same head without advancing its
  lifecycle counters; thread references are merged and deduplicated. For example,
  after F1 is fixed at head H, either `[F2 open]` or `[F1 fixed, F2 open]` at H
  retains F1 and admits F2. An identical full-set retry appends nothing. First
  marking an open finding `fixed` still requires a repaired head; the error
  explains that already fixed findings can instead be omitted or repeated.
- To repair a historical omission error, pass an explicit correction envelope
  through the existing `observe --findings-file` path and an exact
  `--expected-state` tip. `--auto-state` cannot admit a correction.

  ```json
  {
    "schema_version": "forge-cli.review-loop-correction.v1",
    "correction": {
      "corrected_record": "sha256:<erroneous-record-digest>",
      "reason": "omitted-findings"
    },
    "findings": [
      {"lifecycle_fingerprint": "correctness:component:invariant", "status": "open"}
    ]
  }
  ```

  Include the complete current inventory using its canonical identities,
  including unchanged terminal findings.
  The named ordinary observation must be at the current head. The chain must
  prove each restoration was an open finding whose status alone became fixed:
  a genuinely observed fixed disposition cannot be restored through this path.
  Unrelated dispositions, blocking bits, roots, and thread metadata cannot change.

  A `review-loop-correction` record appends the restored state and a receipt with
  `corrected_record`, `reason`, and sorted `restored_findings`. Existing record
  bytes and digests stay intact. Lifecycle/repair/reopen counters, budgets, and
  extensions are retained. Lost no-progress debt is restored from the proven
  prior inventory, including a durable stop if its budget is exhausted.
  A matching unextended false-reopen stop
  may be cleared only for the identical attempted inventory; unrelated or already
  extended stops require their normal path.

  If the original attempted rows used a lifecycle alias distinct from its root,
  include those rows in optional `correction.attempted_findings`. They accept
  the ordinary observation keys, including `lifecycle_fingerprint` and
  `disposition`. Their digest must exactly match the stored stop, while their
  canonical inventory must match the corrected dispositions, blocking bits,
  roots, and threads. Proof without a false-reopen stop is refused.

  The receipt retains normalized, sorted `attempted_findings` when supplied.
  Omission of the optional proof leaves older receipt bytes unchanged.
  Chain parsing replays the proof and rejects altered aliases, inventories,
  budgets, or unrelated findings. Use a CLI version that understands this
  record kind to read a corrected chain.

  An identical retry against the fresh corrected tip appends nothing within
  its original assignment. Reusing that receipt after reassignment fails as
  `review_correction_invalid` before any provider write. Establish the new
  reviewer interval with an ordinary observation inventory instead.

#### Repair budgets and extensions

- The default budget is five repair rounds, two consecutive no-progress rounds,
  and zero automatic reopens for a previously fixed lifecycle fingerprint.
  Same-head/same-findings retries append nothing. Only a new reviewed head
  advances a round. The no-progress budget applies only while open blocking
  findings remain; a clean reviewed head resets it. A strict reduction in
  open-finding cardinality is mechanical progress. Stable-fingerprint collisions, reopens, no progress,
  and the round limit fail closed as typed terminal errors. An extendable error
  first appends a durable hard-stop receipt, so a restart returns the same stop.
- At the no-progress ceiling with an open blocking finding and no durable stop,
  `inspect` reports `ceiling_proposal`: the stop code, budget field, increment,
  proposal digest, and exact approval marker bound to the current state tip.
  Inspection is read-only. An authorized maintainer may post the exact marker
  as a new PR comment after that state. The assigned writer consumes it with:

  ```sh
  forge-cli pr review-loop extend <pr> --expected-head <current-head> --expected-state <state-tip> --stop-code review_no_progress --budget-field max_no_progress_rounds --increment 1 --proposal-digest <proposal-digest> --approval-comment <comment-id>
  ```

  This appends one extension, retaining the finding inventory and history. A
  stale head, state, proposal, or approval is refused. If the state advances,
  inspect again and obtain a fresh approval. No duplicate review observation
  is needed. `observe --dry-run` is a prediction, not a durable observation;
  an actual extendable stop follows the separate post-stop flow below.
- A durable terminal budget error includes an exact extension proposal, but
  never extends itself. `extend` is a separate action requiring the stopped state tip,
  expected head, proposal digest, field/increment, stop code, and a newer
  comment on the same PR from an `OWNER`, `MEMBER`, or `COLLABORATOR` carrying
  the exact approval marker. The stop code must map to its canonical budget
  field and the proposal must match the active receipt. Each proposal is
  consumable once; retry and delivery paths cannot silently increase a budget.
- `--expected-head` is always the current provider head. At the no-progress
  ceiling (no durable hard stop), a repair pushed after the last observation makes
  that head differ from the ledger head; `extend` then requires the provider to
  prove it descends from the ledger head, binds the extension record to the ledger
  head, and leaves the next observation to record the repaired head. Unrelated
  heads are refused as `review_state_conflict`; when the head was rebased without
  a content change, record the verified rebase below instead. A durable hard stop
  keeps its rule: observation resumes only at the stopped head, so `extend` accepts
  only the stopped head, and a repaired head needs the signed fast-forward
  supersession.
- To terminally accept remaining risk after a durable hard stop, use an
  explicit acceptance envelope with `observe --expected-head <stopped-head>
  --expected-state <current-tip> --findings-file acceptance.json`:

  ```json
  {
    "schema_version": "forge-cli.review-loop-acceptance.v1",
    "acceptance": {
      "stopped_record": "sha256:<latest-stopped-review-loop-record>",
      "attempted_findings": [
        {"fingerprint": "correctness:component:invariant", "status": "open"}
      ],
      "approval_comment": 123
    },
    "findings": [
      {"fingerprint": "correctness:component:invariant", "status": "accepted"}
    ]
  }
  ```

  `attempted_findings` must prove the exact canonical inventory digest in the
  stop, including thread references and root-cause identities. The proposed
  `findings` may only change `open` rows to `accepted`; every other row must
  remain identical, every previously open identity must be present, and no
  blocking open finding may remain. `accepted` represents accepted risk or a
  decision not to fix. It does not claim that a repair occurred.

  First omit `approval_comment` and run `observe --dry-run` to obtain the exact
  required marker in the `observation_transition` verdict. The proposal digest
  binds the stopped record, head, attempted inventory, and proposed inventory.
  A maintainer then posts that marker as a standalone line in a newer comment
  on the same PR, authored by an `OWNER`, `MEMBER`, or `COLLABORATOR`:

  ```text
  <!-- forge-cli:review-loop-acceptance:v1 proposal=sha256:<proposal-digest> -->
  ```

  Set `approval_comment` to that comment's numeric ID, rerun `--dry-run`, then
  perform the live observation against the explicit current tip. An extension
  approval marker grants no acceptance authority. Missing, unauthorized, stale,
  wrong-PR, or mismatched approval fails as `review_acceptance_approval_invalid`
  before any write. Invalid proof, altered dispositions, a stale stopped record,
  or `--auto-state` fails closed; inventory violations use
  `review_acceptance_invalid`. Both acceptance errors expose typed recovery
  details (`retryable`, `next_action`, and `recovery`). Existing head, tip,
  designated writer, native review, and merge gates continue to apply.

  The appended `review-loop-acceptance` record retains the original stop and
  canonical attempted inventory, named accepted fingerprints, proposal digest,
  and approval reference. Original records remain byte-identical. The latest
  state clears the active stop and records the dispositions at the stopped
  head, preserving rounds, no-progress counters, budgets, extensions, and
  existing finding lifecycle counters. No extension or new repair round is
  required, including when an extension was already applied. Convergence then
  passes when the other merge gates pass. `inspect` and `observe` expose the
  historical receipts in `accepted_risks`, including the original stop.
  Identical retries at the fresh tip append nothing; a retry from an older
  designated assignment cannot establish a new review interval. Readers must
  understand the new record kind before consuming a chain that contains it.
- An applied extension still binds the stopped head and the exact canonical
  inventory: reviewer surrender/reassignment, a new assignment generation, or
  a changed base does not clear that binding. A mismatched observation returns
  `review_state_conflict` with recovery commands in the message, including in
  `observe --dry-run` preflight. Start with
  `forge-cli pr review-loop inspect <PR> --format json`.

  If the provider head is unchanged, replay the original inventory whose digest
  matches `hard_stop.observation_digest`:

  ```bash
  forge-cli pr review-loop observe <PR> --expected-head <stopped-head> \
    --expected-state <current-tip> --findings-file <original-findings.json>
  ```

  The already applied extension is not applied again. An unapplied extension
  still requires its exact approval and `extend` before replay. An altered
  inventory cannot reuse that approval. If the provider head advanced, follow
  the signed fast-forward supersession below instead; it requires fresh
  approval even when the previous extension was consumed. Unsupported head
  changes remain blocked. Neither recovery resets history or grants budget
  implicitly.
- When a stopped attempt at A is superseded by a signed fast-forward to B,
  inspect the current tip and pass this explicit findings-file wrapper to
  `observe` with `--expected-head B --expected-state <current-tip>`:

  ```json
  {
    "schema_version": "forge-cli.review-loop-supersession.v1",
    "supersession": {
      "superseded_record": "sha256:<latest-stopped-state-record-digest>",
      "reason": "signed-fast-forward"
    },
    "findings": [
      {"lifecycle_fingerprint": "correctness:component:invariant", "status": "open"}
    ]
  }
  ```

  Include every open finding. The provider must prove A is an ancestor of B
  and every newly reachable commit has a valid verified signature. Comparison
  proof is read completely, with a bound of 100 commits; divergence, unsigned
  commits, truncated proof, stale tips, and unknown fields fail as
  `review_supersession_invalid`. Offline `validate` checks only the input shape;
  `observe --dry-run` also checks provider proof, writer ownership, head and tip.
  The independent 64 KiB marker and complete-comment limits remain binding;
  large retained inventories may reach those limits below the commit cap.

  A `review-loop-supersession` record retains the stopped A attempt and all prior
  records. Its receipt names the superseded record, A, verified commit IDs, and
  canonical findings. Readback replays the transition and rejects counter or
  budget mutation. The successful observation head stays unchanged until resume;
  the enclosing record and fresh stop bind B. Counters, findings, budgets, and
  consumed extensions remain intact. Even if A's extension was already consumed,
  B gets a fresh proposal with `extension_applied: false`.

  Inspect that new tip,
  obtain a newer maintainer approval carrying B's exact proposal marker, run
  `extend` at B, then resume the identical B inventory through ordinary `observe`.
  A's approval cannot be reused. An identical retry at the fresh tip appends
  nothing within its original reviewer assignment. After reassignment, the old
  receipt cannot bootstrap the new interval and is refused before provider writes.
  Use the current stop's approval/extension path before an ordinary observation.
  No force push or manual ledger edit is needed. Older readers must upgrade before
  reading the new record kind; designated reviewer rebinding remains required
  when the assigned head changes.
- When a reviewed head A was rebased onto a newer base without a content
  change, an ordinary observation at the rebased head B would spend a repair
  round (and stop at the round limit). Record the rebase instead, before any
  ordinary observation at B, with `observe --expected-head B --expected-state
  <current-tip> --findings-file rebase.json`:

  ```json
  {
    "schema_version": "forge-cli.review-loop-rebase.v1",
    "rebase": {
      "from_record": "sha256:<latest-review-loop-record-digest>",
      "old_base": "<base A was reviewed on>",
      "new_base": "<base B was rebased onto>"
    }
  }
  ```

  The caller supplies only these three facts:

  - `from_record` must be the latest review-loop record; A is its state head,
    and B is `--expected-head`, which must equal the provider head. The state
    must have no hard stop and no open blocking finding. The same
    designated-writer gate as `observe` applies, and a delivery outcome body is
    refused.
  - Neither base is taken from the caller: both are derived, and the envelope's
    values must equal them. `old_base` is the unique `git merge-base --all` of
    A and the recorded review base (the latest rebase's `new_base`, else the
    latest assignment's `base_sha`); `new_base` is the unique merge base of B
    and the provider base branch tip. A claimed base older than these could
    re-apply target history the target later reverted.
  - Rebases chain: when a verified rebase record is newer than the latest
    assignment, its `new_base` is the recorded review base, because each link
    was proven by this tool. A second rebase therefore starts from the first
    rebase's `new_base` and can never rewind below it.
  - A rebase never retargets: the provider base branch must still be the
    latest assignment's `base_ref` (`base-ref-changed`), the same rule as the
    base-sync carry-over. Otherwise another branch's tip could carry an
    unreviewed commit into the derived `new_base`.
  - The command then verifies the rebase from the caller's local git objects
    in an isolated repository: `old_base` is an ancestor of A and of
    `new_base`, which is an ancestor of B; `old_base` is also the unique merge
    base of A and `new_base`; the clean three-way replay `git merge-tree
    --write-tree --merge-base old_base new_base A` equals B's tree; and the
    aggregate `git patch-id --stable` of `old_base..A` equals that of
    `new_base..B`.
  - A conflict-resolved, edited, or otherwise content-changing rebase, a base
    moving backwards, missing objects, git failures, or a stale or implicit tip
    (`--auto-state`) fail as `review_rebase_invalid` and append nothing; the
    detail names the reason token (`rebase_carry=<reason>`). Fetch missing
    commits and retry, or obtain a new review or open a fresh pull request.
  - Patch-id equality includes diff context, so a rebase whose new base changed
    lines next to the reviewed change is refused.

  The appended `review-loop-rebase` record moves only `head_sha` to B. Round,
  no-progress counter, budgets, findings, extensions, and the absent hard stop
  stay identical; it is not a review and not a repair round. Its receipt names
  `from_record`, `from_head`, `to_head`, `old_base`, `new_base`, the replay
  `tree`, the `patch_id`, and an `equivalence_digest` over those fields. Readback
  replays the transition from the prior records and rejects any record whose
  state differs beyond the head. A rebase record is never deduplicated: an
  identical retry sees the moved tip and is refused. A durable hard stop is
  never carried; it keeps its approved extension path. A native designated
  review of B is still required before merge. Older readers must upgrade
  before reading the new record kind.

  Handoff admission (`pr review-handoff check`, and through it `pr merge` and
  `pr deliver`) never trusts a rebase record:

  - It walks the reviewed head's lineage back through every
    `review-loop-rebase` link, across assignment boundaries, until a state
    record names another head. A lineage without a rebase keeps the strict
    provider-base equality.
  - For a lineage with a rebase it reads the provider base tip and branch once.
    The branch must equal the latest assignment's `base_ref` and each link
    prefix's assigned branch, and the assignment's `base_sha` must be on the
    target. These checks replace the strict provider-base equality.
  - It re-runs the rebase verifier above for each link, with the recorded
    review base of that link's own ledger prefix. The receipt's `tree`,
    `patch_id` and `equivalence_digest` are audit fields only.
  - Any failure, including missing objects, is `awaiting_designated_review`
    with `rebase_carry=<reason>` and a fetch recovery in the detail. Only an
    `APPROVED` designated review at the admitted head passes; no pre-rebase
    review becomes a candidate.
- An observation can only be appended at the current provider head, so history
  cannot be backfilled, and first marking a finding `fixed` requires a repaired head.
  Together those force the observation to precede the repair push: observe the
  reviewed head as `open`, push the repair, observe the repaired head as
  `fixed`, then merge at that head. Doing every repair first and then trying to
  record the history is unrecoverable, because the pre-repair head is gone and
  the round count cannot be reconstructed.

#### Output and offline validation

- The three provider-backed commands emit their own
  `cli.forge-cli.pr.review-loop.*.v1` schema with `data.appended` and
  `data.outcome_posted`. Only `observe` can set `outcome_posted`, and never
  without `appended`. an `inspect` dry-run is offline and reports the command-specific
  read/transition plan. An `extend` dry-run reads the pull request and ledger and
  runs the same head and tip checks as the real call, but skips the approval read and
  the append.
- `validate --findings-file <path>` is the offline payload check, mirroring
  `pr review validate`. It emits `cli.forge-cli.pr.review-loop.validate.v1` with
  `data = { shape, row_count, identity_count, dispositions[], blocking_count,
  duplicate_identities? }` and carries neither `appended` nor `outcome_posted`,
  because it never appends. It takes no id, resolves no provider context and
  runs no backend, so it is provider-independent and `--provider`, `--repo`,
  `--host` and `--dry-run` have no effect on it.

  Its accept/reject decision is not a second implementation of the payload
  rules: it calls the same canonicalization `observe` calls, so lifecycle
  fingerprint form, identity collisions (`review_fingerprint_collision`) and
  blocking normalization for terminal dispositions are decided by one piece of
  code. Head and state-tip compare-and-swap, the transition against stored
  state, and the rendered comment need the provider and stay with
  `observe --dry-run`. Failing `validate` therefore proves an append cannot
  succeed; passing means the payload itself is acceptable.

  Accepted dispositions are `open`, `fixed`, `accepted`, `preference` and
  `follow-up`. A finding that reappears is submitted as `open`; the state
  machine decides whether that is a reopen, and `reopened` is not an input.
- `observe --dry-run` is a faithful non-mutating preflight. It reads and
  validates the findings payload and any outcome body, resolves the pull request,
  performs the head
  and state-tip compare-and-swap comparisons, evaluates the transition, and
  renders the exact comment the live append would post, then reports each
  verdict in `data.preflight[]` — the same element shape as
  `pr deliver --dry-run`'s `local_preflight[]`, under a different name because
  these rules include provider reads. `data.preflight_ok` is the conjunction and
  `data.would_append` reports whether the real run would append a new
  generation — true for an accepted state-changing transition, and also for an
  extendable budget error, which appends a durable hard-stop receipt before
  failing, so predicting only "this fails" would understate it. When an
  unextended durable hard stop already exists the live path returns that stop
  *without* appending, and the dry run mirrors that: `would_append` is false and
  no comment is planned.
  `data.planned_comment` reports the planned write as
  `{visible_metadata, includes_outcome_body, bytes}`, where the established
  `visible_metadata` field now carries the checkpoint sentence and `bytes` is the
  complete rendered body the size limit binds. It is present only when a write is
  planned, and the `state_comment_body` verdict is likewise reported only then: an
  already-current chain writes nothing, so there is no body to check and no
  outcome to post. The sweep does
  not short-circuit, so the local payload verdict is
  reported even when the provider is unreachable; that is the supported way to
  check a findings file without writing durable provider-visible state, which a
  live `observe` does on success.

### `pr pending-review delete` compatibility surface

- `pr pending-review delete <id> --review <PRR_...> --expected-head <sha>
  --expected-commit <sha> (--expected-body <text> | --expected-body-file <path>)
  --confirm-abandoned [--confirm-inline-content-loss --expected-inline-comments
  <count>]` emits
  `cli.forge-cli.pr.pending-review.delete.v1` and is a GitHub-only recovery
  primitive. GitLab and local return `provider_unsupported` (`USAGE 64`).
- Before mutation it fetches the named PR, reads a complete paginated
  pending-only membership snapshot while retaining only the named review body,
  and requires `--review` to name an entry whose PR head, review commit, and
  normalized body exactly match the required expected values. The entry must
  also have provider-native
  `viewerDidAuthor: true` and `viewerCanDelete: true`. A missing or
  already-submitted node returns `pending_review_not_found`; ownership and
  delete-capability failures return `pending_review_author_mismatch` and
  `pending_review_not_deletable`; content drift returns the corresponding
  `pending_review_*_mismatch`. Submitted-review parsing is independent and
  cannot block this recovery path.
- After the membership checks, the command takes the private cross-process
  viewer/repository/PR lease and reads the exact review node again immediately
  before deletion. It revalidates PR membership, head, commit,
  body, ownership, and delete capability. `pending_review_pr_mismatch` rejects
  a moved or inconsistent target. The target's inline draft-comment
  `totalCount` must equal the confirmed count: zero by default, or the
  `--expected-inline-comments` value. Any other count returns
  `pending_review_inline_comments_present` with the provider count and no
  mutation. The two inline flags require each other, and the count must be at
  least one.
- The inline confirmation is the typed recovery route when `inspect` returns
  `review_snapshot_incomplete`, for example because a file-level draft thread
  outside the diff reports an anchor that differs from its review thread. Then
  `discard` has no snapshot digest to bind. This route reads no comment
  anchors. It stays bound to the review node, PR head, review commit, exact
  body, the author's own identity (`viewerDidAuthor` and `viewerCanDelete`),
  and the inline comment count. Like every delete, it never submits the
  review. `pr review --recover-pending` still deletes only body-only drafts.
- Only the revalidated node id is passed to `deletePullRequestReview`, the
  returned id must match, and an exact-node read must reconcile provider absence
  before success. The success payload is
  `data = { provider, number, url, head_sha, commit_sha, review_id, review_url,
  author, deleted }`. GitHub does not expose content compare-and-swap on this
  deletion mutation. The lease excludes cooperating forge-cli processes, while
  explicit abandonment confirmation, immutable content guards, reconciliation,
  and the confirmed inline-comment count bound the irreducible same-identity
  non-cooperating-client window between the exact final read and delete.
- `--dry-run` is offline. It validates a named `--expected-body-file`, renders
  the PR guard, complete snapshot, exact-target read, and delete plans, and
  never emits the expected body or its file path.
- Expected and provider review bodies are limited to 64 KiB. Inline values and
  named files are checked before provider access; file and live stdin inputs use
  bounded reads. Oversized expected input returns
  `pending_review_body_too_large`, while an oversized provider body fails the
  snapshot closed as `review_snapshot_incomplete`.
