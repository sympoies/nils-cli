## 2026-12-21 - Remove duplicate Claude hook dispatches during setup
<!-- devlog-id: 2026-12-21-claude-hook-selector-reconciliation -->

### Result

- Reviewed Claude setup replaces the obsolete managed command with one current
  selector per matcher.

### Why / context

- A current selector could mask an older launcher in the same settings.
  Matching the entire generated command by digest lets setup detect drift
  without claiming user edits.

### Evidence

- The synthetic setup test recorded two calls for each of PreToolUse,
  PostToolUse and PostToolUseFailure before the fix. Apply and repair now
  dispatch once per matcher and leave settings unchanged on a second run.

### Links

- <https://github.com/sympoies/nils-cli/issues/5022>

### Follow-ups

- After upgrading, re-apply agent-hook setup on each Claude host. Review the
  dry-run plan, apply with its digest and verify one dispatch per event.
