## 2026-12-17 - Correction: federation fixture registry edits are serialized with the broker
<!-- devlog-id: 2026-12-17-issue-4322-correction-federation-registry-lock -->

### Result

- Correction for the folded entry
  2026-11-30-federation-acceptance-registry-lock (Serialize federation
  acceptance registry edits with the broker), whose Evidence section carried
  the - TODO placeholder through the v1.46.4 fold.
- The real validation for that change (PR #4270): the fixture mutation test
  remote-mailbox-registry-mutation.test.mjs was red on the previous unlocked
  rewrite (the broker commit was dropped) and green after; cargo test -p
  nils-agent-session --test remote_mailbox passed 30 consecutive runs; the
  local-fast gate audits, file-size ratchet, fmt, clippy and the tempdir probe
  passed.

### Why / context

- Merged fragments and month entries are immutable, so a correction entry is
  the required route; the placeholder reached the fold because no check refused
  it (#4322).

### Evidence

- PR #4270 Test plan records the red-green fixture mutation test, the 30
  consecutive remote_mailbox runs, and the local-fast gate result.

### Links

- <https://github.com/sympoies/nils-cli/pull/4270>
- <https://github.com/sympoies/nils-cli/issues/4322>
