## 2026-12-27 - Protect the last refresh token during login removal
<!-- devlog-id: 2026-12-27-codex-auth-remove-refresh-guard -->

### Result

- codex-cli auth remove now refuses before confirmation when it cannot verify a
  second current refresh token for the same identity. It repeats the check
  after interactive confirmation because the active login or stored file
  can change while the prompt is open. Only --force overrides the guard.

### Why / context

- A stale copy may contain a spent token. Removal shares the timestamp
  comparison with auth sync and holds the existing writer lock through
  deletion.

### Evidence

- All 24 removal tests passed. Before the fix, three refusal cases deleted the
  protected file. Two terminal tests reproduced deletion after a login switch
  or target replacement during confirmation and now verify file preservation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4552>
