# Review Specialists Primitive

`review-specialists` is the deterministic CLI primitive for the
`code-review-specialists` workflow. The workflow still owns reviewer judgment,
specialist selection, red-team narrative, and provider decisions. The CLI only
validates, normalizes, merges, renders, bundles, and scopes local review data.

## Boundary

The CLI never:

- runs specialist prompts or calls model providers;
- spawns subagents;
- posts GitHub or GitLab comments;
- opens issues or pull requests;
- makes merge, close, approve, or request-changes decisions.

Use `review-evidence` for retained review evidence records and use the owning
provider workflow for live PR or issue actions.

## Finding Input

Each finding is one JSON object per line:

```json
{"severity":"high","confidence":0.82,"path":"src/api/users.rs","line":42,"category":"api-contract","summary":"Response shape changed without migration guidance.","evidence":"Diff removes a field while callers still read it.","recommendation":"Add compatibility handling or update callers and tests.","specialist":"api-contract","test_suggestion":"Add a contract test.","actionable":true}
```

Required fields are `severity`, `confidence`, `path`, `summary`, `evidence`,
`recommendation`, and `specialist`. Optional fields are `line`, `category`,
`fingerprint`, `root_cause_fingerprint`, and `test_suggestion`. In advisory
mode, `actionable` is also optional and defaults to `false`. Delivery mode
requires every finding to declare the boolean explicitly as `actionable: true`
or `actionable: false`; missing or null actionability fails as
`review_actionable_required`. Use `true` only when the owner must make a code,
doc, test, or config change and the provider flow should create a resolvable
line/file thread.

For a blocking delivery finding, include `input_or_state` and `wrong_result`
as separate nonblank strings. For example, an empty queue is the state and a
worker panic on dequeue is the wrong result. Keep the reproduction details in
`evidence`. Normalization and merge preserve both fields. On an enrolled PR,
`forge-cli pr review-loop observe` refuses an open blocker missing either
field. See [tier budgets and approval authority](../../crates/forge-cli/docs/specs/forge-review-state-v1.md#tier-budgets-and-approval-authority).

Severity aliases normalize to `critical`, `high`, `medium`, `low`, and `info`.
Confidence must be `0.0..=1.0`. Unknown fields are rejected so fixture drift is
visible during validation. The closed specialist values are `api-contract`,
`data-migration`, `maintainability`, `performance`, `quick`, `red-team`,
`security`, and `testing`; `quick` is accepted as a finding producer but is not
part of the scope command's multi-specialist initial wave.

## Recording review depth

1. Inspect the PR's tier and assignment. For an enrolled PR, review the
   entire first comparison. For a repair, compare the last reviewed head
   with the new head. Review the full change again if the merge base moved.
2. For high risk, the assigned reviewer runs a focused test on the reviewed
   head in an isolated checkout, undoes the key production change there and
   reruns the same test. Confirm the expected assertion fails. A setup error
   or build failure does not demonstrate the regression. Restore the change
   and confirm the test passes. Undo a deletion by restoring the merge-base
   file. If only tests and documents changed, break the production behavior
   covered by a changed test. When no changed test survives and no production
   path changed, account for each deleted test file instead.
3. Put the comparison and any reverse check beside the findings in the
   [observation envelope](../../crates/forge-cli/docs/specs/forge-review-state-v1.md#review-depth-and-reverse-checks).
   Include the failing test path and all undone paths. Keep private data out
   of the test command and observed failure.
4. Run `forge-cli pr review-loop observe <PR> --expected-head <SHA> --findings-file review.json --auto-state --preflight`
   as the assigned reviewer. Inspect the resulting tier and state before
   publishing. Repeat a reverse check when a repair changes a covered file.
   The author cannot supply this evidence for the reviewer.

## Commands

```bash
review-specialists scope --base main --format json
review-specialists validate --input findings.jsonl --format json
review-specialists merge --input findings.jsonl --summary-out review.md
review-specialists merge --mode delivery --input findings.jsonl --format json
review-specialists render --profile provider-review --input findings.merged.json \
  --reviewable 'PR #123' --lens testing --lens-verdict findings \
  --scope 'changed test paths' --evidence-reviewed 'focused tests and diff' \
  --out review.md --thread-out review-threads.json
review-specialists render --profile issue-body --input findings.merged.json \
  --repo sympoies/nils-cli --ref HEAD --out issue.md
review-specialists bundle --input findings.jsonl --out-dir target/review-specialists/bundle \
  --profile issue-body
```

`scope` shells out to local `git` and emits changed files, diff-line counts,
stack signals, test framework signals, suggested specialists, forced
specialists, small-diff skip metadata, and red-team trigger metadata.

In a checkout with remotes, `scope` reads the default commit advertised by the
remote named by the base's remote-tracking ref, or by the sole configured remote
for a local base. With multiple remotes, use a remote-tracking base such as
`upstream/main` to identify the target repository. The advertised commit must be
available locally. An ambiguous remote, unreadable tip or invalid
`.forge-review-risk.toml` stops the command. An isolated fixture without a
remote and a repository whose default tree lacks policy use the total-line trigger.

With policy, `production_lines` excludes documentation, tests and generated
files. A rename counts once if either endpoint is production. If Git cannot
report a line count for a production change, scope returns
`scope-evidence-incomplete`. Above 200 production
lines, `red_team.suggested` is true. A high-risk endpoint on the same
comparison makes it required. An explicit red-team request always requires
the specialist. The merge of findings independently requires red team for
any critical finding.

`validate`, `merge`, and `bundle` default to advisory mode. Advisory mode keeps
the compatibility behavior: it deduplicates by explicit `fingerprint` when
present and otherwise computes one from `path`, `line`, `category`, and
`summary`.

Delivery mode requires every row to declare a stable
`<category>:<component>:<invariant>` fingerprint and an explicit boolean
`actionable` classification. Its first fingerprint segment must match the
finding category. An optional `root_cause_fingerprint` groups multiple lens
observations under one lifecycle identity without dropping their `source_rows`.
Incompatible reuse fails as `review_fingerprint_collision`; missing explicit
identity fails as `review_fingerprint_required`; missing explicit actionability
fails as `review_actionable_required`. Delivery output uses the v2 finding/merge
schemas and exposes `lifecycle_fingerprint` for the downstream review-loop
ledger. The highest-confidence row becomes the primary finding, with confirming
specialists retained in deterministic order.

### Migrating advisory findings to delivery

Before switching a producer to `--mode delivery`, add both an explicit stable
fingerprint and `actionable: true` or `actionable: false` to every JSONL row.
Do not infer actionability from severity: a material informational finding may
remain summary-only with `false`, while any finding that requires an owner
change uses `true` and becomes eligible for a native provider thread. Classify
all rows before retrying; a mixed validation batch receives generic
correct-all-errors recovery rather than actionability-only guidance.

```json
{"severity":"medium","confidence":0.8,"path":"src/config.rs","category":"maintainability","summary":"Document the retained tradeoff.","evidence":"The behavior is intentional.","recommendation":"Keep the evidence in the review summary.","specialist":"maintainability","fingerprint":"maintainability:review-output:retained-tradeoff","actionable":false}
```

The downstream observation array may attach an explicit `status` or
`disposition` of `open`, `fixed`, `accepted`, `preference`, or `follow-up` to a
lifecycle fingerprint. Omitting a previously open finding on the same head is
not a disposition; `forge-cli` requires the explicit field or a repaired head.

`bundle` writes:

- `findings.normalized.jsonl`
- `findings.merged.json`
- `specialist-review.md`
- one optional profile artifact such as `issue-body.md`
- `review-threads.json` whenever the optional profile is `provider-review` or
  its `pr-comment` compatibility alias

Invalid input fails before bundle artifacts are written.

## Render Profiles

- `terminal`: compact summary for chat or local terminal output.
- `report`: full specialist report sections.
- `issue-body`: follow-up-oriented issue body.
- `provider-review`: canonical marker, Review Report fields, findings table,
  and optional actionable line/file thread artifact.
- `pr-comment`: compatibility alias to `provider-review`; it cannot render the
  retired bullet body.
- `evidence`: compact JSON summary for evidence linking.

Provider profiles are local renderers only. They do not post anything.

`provider-review` and its `pr-comment` alias require `--reviewable`, `--lens`,
`--scope`, and `--evidence-reviewed`; omitting one fails with
`provider-review-metadata-required` (exit 64) and writes no body. Supplying one
of the retired placeholder strings (`not provided`, `unspecified`, `no input
files`) fails the same way — typing a placeholder conveys no more than omitting
the flag, and would otherwise reproduce the published header by hand. The
envelope's `details` names `missing` and `placeholder` separately. These profiles
render a header that is published verbatim under a reviewer's name, and the
renderer previously substituted `not provided` / `unspecified` and synthesized
`Evidence reviewed:` from the input file list — a reasonable default for a local
report, and a wrong one for a published body, since the substitution was only
discovered after publication.

`--lens-verdict` stays optional: its fallback is derived from the merged
findings (`pass` when empty, `findings` otherwise), which is a correct default
rather than a placeholder. Every other profile is unaffected.

## Downstream Skill Adoption

`code-review-specialists` can replace its Python helper by calling:

```bash
review-specialists scope --base <ref> --format json
review-specialists merge --input <findings.jsonl> --summary-out <report.md> --format json
```

The skill should continue to author findings, choose specialist lenses, decide
whether red-team review is warranted, and route any live provider actions
through the appropriate provider workflow.
