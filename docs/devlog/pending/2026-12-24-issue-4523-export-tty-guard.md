## 2026-12-24 - claude-cli auth remote export refuses a terminal stdout
<!-- devlog-id: 2026-12-24-issue-4523-export-tty-guard -->

### Result

- auth remote export now exits 64 when stdout is a terminal, printing no payload
  on either stream and naming the refusal and --allow-tty on stderr; --allow-tty
  lifts the refusal

### Why / context

- The export payload carries live access tokens and stdout is its only
  destination, so a mistyped redirect printed the tokens into the operator
  terminal and whatever recorded it. The SSH transport always runs the export
  with a piped stdout, so auth remote pull never meets the refusal

### Evidence

- cargo test -p nils-claude-cli (95 unit, 207 integration); the new
  pseudo-terminal test reproduces the leak first and passes after the guard

### Links

- <https://github.com/sympoies/nils-cli/issues/4523>
