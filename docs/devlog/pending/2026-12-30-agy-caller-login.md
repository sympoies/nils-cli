## 2026-12-30 - Protect the caller’s agy login before replacing either layout
<!-- devlog-id: 2026-12-30-agy-caller-login -->

### Result

- On Linux, auth use and active pull refuse to replace a separate caller login
  until a saved profile can restore it. The switch warning identifies the
  managed backup.

### Why / context

- When the markers disagree, the destination can hold the only copy of the
  caller’s login. Backing up the managed login leaves that file unprotected.

### Evidence

- Five synthetic CLI tests failed before the fix, covering both layouts, a
  missing managed file, active pull and a renewable login with only an
  access-only match.

### Links

- <https://github.com/sympoies/nils-cli/pull/5522>
