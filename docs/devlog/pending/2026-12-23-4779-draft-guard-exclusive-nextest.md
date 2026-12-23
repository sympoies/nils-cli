## 2026-12-23 - Run the Claude draft-guard fallback test exclusively in nextest ci runs
<!-- devlog-id: 2026-12-23-4779-draft-guard-exclusive-nextest -->

### Result

- ".config/nextest.toml" gains one ci-profile override so the Claude
  draft-guard fallback test
  (serve::tests::terminal_mailbox::draft_guard::notices::configuration_fallback::claude_configuration_fallback_preserves_drafts_and_delivers_once,
  lib test binary) runs with no other test in flight (threads-required =
  "num-cpus"), following the #4711 remedy for the terminal_wrap guarded-send
  tests.
- Production behavior is unchanged: the 1 s pane-observation timeout, the 15 s
  guarded hold budget, and the draft-preservation and delivered-once assertions
  all stay as they are.

### Why / context

- The test drives the in-process serve against the modeled tmux Python script;
  every coordination drain probes the pane under the production bounds. On a
  CPU-starved runner an interpreter start can outlast the 1 s bound, the
  guarded send fails before its claim, the notification defers as
  provider-not-ready / notice-attempt-not-admitted, and the delivery assertion
  fails intermittently (#4779).
- The deferred receipt is not lost: the production loop re-picks it about every
  second until it delivers, so the remedy targets test determinism, not a
  delivery gap.
- The lib test binary carried the same hazard the guarded_send binary
  terminal_wrap tests already had; #4704 established the remedy class (reserve
  every test slot for the affected test) after retries and serial groups proved
  insufficient because the contention comes from the rest of the suite. Raising
  budgets through a test-only seam was rejected there and is rejected here as
  well.
- The exact single-test filter binds exactly one test; the override spends only
  the runtime of the affected test (roughly 12-15 s alone) with no other test
  in flight.

### Evidence

- Repro: a CPUQuota=10% scope reproduces the exact CI signature at
  mailbox_notice_fallback.rs:264 (queued receipt, not-admitted history);
  CPUQuota=5% fails earlier at the composer observation; unthrottled passes.
- Single-test battery (probe configuration, clean environment, sequential): 49
  of 50 passed; the one failure reproduced the exact CI signature under ambient
  host starvation with no in-suite contention (3127 tests filtered out) - the
  boundary of what exclusivity addresses.
- Whole-package ci-profile runs (first, fail-fast form, not the count): 3 of 9
  runs completed the full 4204-test suite green (459.6 s / 432.7 s / 444.2 s);
  the target test passed in all 4 runs that reached it (12.85-13.68 s each);
  zero tempdir leaks across all 9 runs; junit timestamps in a full run show the
  target 12.9 s window with zero overlap against the other 4203 tests. The
  early stops were six distinct unrelated time-tight tests.
- Counting battery (9 consecutive whole-package runs with nextest
  --no-fail-fast): complete — 9 of 9 green on an 8-thread Linux host (Rust
  1.99.1; the repository pins 1.100.0, and CI on the PR head covers the
  pinned version). Every round: 4213 tests run, 4213 passed, 4 skipped, 0
  failed; the target test passed in all nine rounds (6.7-13.2 s each); round
  durations 517-554 s. One round had concurrent unrelated test activity from
  another session on the host and was recorded with its loads; the round was
  green. No run hit its memory cap. Per-round results are posted to the PR.
- Local-fast gate (workspace lane): passed on the fix branch - full workspace
  Rust test and doc-test lanes green, test-env isolation guard ok.

### Links

- <https://github.com/sympoies/nils-cli/issues/4779>
- Precedents: #4704 / #4711 (terminal_wrap exclusivity), #4983 / #4767 (probe
  under ci profile), #5059 (macOS quarantine of the same failure signature).
