## 2026-12-13 - agent-session: refuse inconsistent idle-ready boundary refreshes with a named reason
<!-- devlog-id: 2026-12-13-issue-4453-idle-boundary-named-refusal -->

### Result

- Store::observe refuses with idle-ready-boundary-inconsistent (message plus an
  actionable hint) instead of silently invalidating.
- Fresh evidence that cannot re-establish the watermark keeps the record
  invalidated.
- A duplicate against a spent (consumed) watermark still returns Ok(None) and
  never re-arms the boundary.
- Added one negative test per close_turn carried-start filter (Claude-provider,
  identified-turn, same-turn).
- Each fails when its filter is removed, verified by temporary mutation and
  restored afterwards.

### Why / context

- #4453: fresh idle evidence that cannot re-establish an invalidated boundary
  used to invalidate it silently.
- F3 of the #4462 review deferred the named refusal here; F5 noted the three
  close_turn carried-start filters had no negative test.

### Evidence

- The refusal test fails on the baseline (observe returned Ok(None)) and passes
  after the fix; the red record ships with the PR.
- The existing boundary suite (generation, consumption, completion-evidence
  guards) stays green.
- The background list observer remains a best-effort refresher that discards
  the refusal.

### Links

- <https://github.com/sympoies/nils-cli/issues/4453>
