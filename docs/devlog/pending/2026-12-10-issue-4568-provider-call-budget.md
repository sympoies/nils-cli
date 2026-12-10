## 2026-12-10 - Bound provider calls for the designated-review gate
<!-- devlog-id: 2026-12-10-issue-4568-provider-call-budget -->

### Result

- forge-cli pr review-handoff inspect, check and pr merge count every provider
  call of a run (REST, GraphQL and retries) and stop at
  FORGE_CLI_MAX_PROVIDER_CALLS (default 2000) with exit 69
  provider_call_budget_exhausted; the refusal is sticky, so no merge is sent
  after it.
- With the rate-limit gate on, they read GitHub's core budget before the first
  call and every 50 calls and stop at or below FORGE_CLI_CORE_MIN_REMAINING
  (default 1000) with exit 69 provider_rate_limit_low instead of waiting; an
  unreadable probe does not block.
- Ordinary test-change inspection reads source patches per 100-file page
  instead of one per_page=1 read per file, and check reuses its
  declaration-validation comparison for admission after re-reading the PR
  subject.

### Why / context

- A check on a PR with a few hundred changed files issued thousands of
  sequential REST calls and drained the shared account's core rate limit;
  pagination was bounded, but nothing bounded the run.

### Evidence

- Hermetic gh-stub integration tests: a 250-file finally-approved check went
  from 2528 to 1021 provider calls (PR file reads 512 to 9); ceiling,
  endless-pagination and low-core tests failed before the change and pass after
  it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4568>

### Follow-ups

- Content and blob image reads remain four per modified source file, so a
  check still takes a few seconds per source file
  (<https://github.com/sympoies/nils-cli/issues/4571>).
