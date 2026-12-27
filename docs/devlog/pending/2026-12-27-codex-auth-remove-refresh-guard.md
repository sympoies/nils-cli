## 2026-12-27 - Protect the last refresh token during login removal
<!-- devlog-id: 2026-12-27-codex-auth-remove-refresh-guard -->

### Result

- codex-cli auth remove now refuses before confirmation when it cannot verify a
  second current refresh token for the same identity. Only --force overrides
  the guard.

### Why / context

- A stale copy may contain a spent token. Removal shares the timestamp
  comparison with auth sync and holds the existing writer lock through
  deletion.

### Evidence

- The isolated removal suite passed all 21 tests. Before the fix, three refusal
  cases deleted the protected file.

### Links

- <https://github.com/sympoies/nils-cli/issues/4552>
