## 2026-12-10 - Finish review-handoff checks on large PRs within a time budget
<!-- devlog-id: 2026-12-10-issue-4592-review-handoff-large-pr-budget -->

### Result

- forge-cli pr review-handoff inspect and check read the comparison-base and
  head images of modified source files in one GraphQL read per 25 files; each
  blob is used only when its bytes hash to the provider's git blob sha (and the
  head blob matches the PR file list), and anything unverifiable falls back to
  the per-file REST read.
- Every budgeted run also stops after FORGE_CLI_MAX_PROVIDER_SECONDS (default
  90) of wall-clock time with exit 69 provider_time_budget_exhausted, so a slow
  provider ends with a typed refusal before an external timeout.

### Why / context

- A 283-file PR made about 1,133 sequential REST image reads, under the
  2,000-call ceiling, so inspect and check printed nothing until an external
  115 s timeout killed them.

### Evidence

- Hermetic gh-stub integration tests: a 283-file check and inspect now make no
  per-file contents reads and 12 image batches; a 250-file check went from 1021
  to 31 provider calls and a live merge from 1042 to 52; a zero time budget
  refuses with a stable detail before any call. Both new tests failed before
  the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4592>
- <https://github.com/sympoies/nils-cli/issues/4571>
