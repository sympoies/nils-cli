## 2026-12-15 - Isolate the read-cache generation write-boundaries test from the ambient account broker
<!-- devlog-id: 2026-12-15-issue-4546-read-cache-generation-isolation -->

### Result

- The agent-session tmux_read_cache write-boundaries test now removes
  AGENT_SESSION_CLAUDE_ACCOUNT_BROKER for its duration with the repository
  GlobalStateLock and EnvGuard pattern, so
  mutating_routes_advance_the_read_cache_generation passes deterministically on
  hosts that inherit a managed-session account broker.
- No production code changed: failing closed before any tmux write is correct,
  because a failed account lookup performs no write and leaves no stale
  observation to fence.
- A companion regression test pins the inverse boundary: a create against an
  unreachable account broker fails closed with
  claude-account-broker-unavailable and leaves the read-cache generation
  unchanged, so moving the cache write guard ahead of account resolution fails
  that test.

### Why / context

- The create route resolves the Claude account before it takes the tmux
  read-cache write guard, so when the host environment configures an account
  broker and the broker call fails, create returns before the guard exists and
  the generation never advances. The test outcome therefore depended on the
  daemon environment instead of the write-path contract. The issue suspected
  timing assumptions, tmux version differences, or a generation-counter race;
  the actual cause is the ambient broker environment, reproduced on a Linux
  host with a broken broker argv and absent with a clean environment.

### Evidence

- Before the fix, a broken broker argv (AGENT_SESSION_CLAUDE_ACCOUNT_BROKER
  pointing at a nonexistent executable) failed the create case with nextest
  exit 100; after the fix the same environment passes, as do the broker env
  unset and inherited host env states.
- The whole tmux_read_cache module passes (17 of 17), including the new
  regression test.
- The regression test was shown red on a Linux host by temporarily widening
  the cache write guard ahead of the account resolution — the widened guard
  drops on the failing-broker early return and advances the generation
  (nextest exit 100) — and green again after reverting the temporary change.
- A full scripts/ci/nils-cli-checks-entrypoint.sh --local-fast run on the
  author host fails on two pre-existing create_claude_session test failures
  that reproduce on the unmodified base tree and are unrelated to this change;
  they are host-environment dependent (they also fail with the account-broker
  env unset) and are out of scope for this issue. The tmux_read_cache scope
  itself passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4546>
