## 2026-11-30 - agent-session: sample structured idle at guarded admission after a Claude Stop (#4285)
<!-- devlog-id: 2026-11-30-agent-session--sample-structured-idle-at-guarded-admission-after-a-claude-stop---4285-18ecb4e9fe9ea8a5-37e79b -->

### Result

- A guarded admission that finds an exact Claude Stop with no stored post-Stop
  idle sample now takes one live claude agents sample under the existing
  runtime and revision fences; an idle result admits the wake.
- Busy, waiting, unavailable and unmatched results keep refusing; a stored
  sample is reused for one 15 s sampler interval, and the listing fetch stays
  capped at 1.5 s.

### Why / context

- A Stop that never receives idle_prompt left only a cache that serve writes
  while a client polls its session list, so a headless resident stayed refused
  with send-completion-evidence-missing until a human typed.

### Evidence

- Test-first: stopped_idle tests failed before the change (admission refused
  with send-completion-evidence-missing; sampler stub call count 0 instead of
  1) and pass after it; 194 related agent-session lib tests pass; cargo fmt
  --check and clippy -D warnings are clean.
- Full nils-agent-session run before the rebase: 3584 passed, 14 failed; the
  same 14 doctor, codex dispatch and auth-recovery tests fail on the unchanged
  origin/main baseline in this host sandbox.

### Links

- <https://github.com/sympoies/nils-cli/issues/4285>

### Follow-ups

- Legacy attach reasons for the guarded text wake are a separate path tracked
  in #4277; this change does not cover them.
