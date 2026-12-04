## 2026-12-04 - Recover Claude idle boundaries after turn completion
<!-- devlog-id: 2026-12-04-claude-idle-boundary-recovery -->

### Result

- Preserve an observed Claude turn position when its completed projection omits
  the start time. Preserve the last known start across repeated Claude completions.

### Why / context

- An inconsistent position prevented invalidated boundaries from recovering for
  the same turn.

### Evidence

- Regression coverage exercises a previously invalidated boundary and retains
  existing turn-ordering guards; settled Stop replays verify that intervening
  work rejects a stale token.

### Links

- <https://github.com/sympoies/nils-cli/issues/4461>
