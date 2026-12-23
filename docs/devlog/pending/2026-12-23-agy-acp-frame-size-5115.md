## 2026-12-23 - Keep agy turns alive across large tool results
<!-- devlog-id: 2026-12-23-agy-acp-frame-size-5115 -->

### Result

- The agy bridge accepts provider lines up to 1 MiB. Larger tool updates can
  retain turn bookkeeping while long strings are discarded. Oversized
  permission requests cannot select an option.

### Why / context

- A short edit of a 66,000-byte synthetic file produced a 139,447-byte
  completion line in agy 1.6.2. Dropping a completion altogether would leave
  the tool open.

### Evidence

- An isolated session with the rebuilt bridge completed a single-call read and
  a subsequent edit of that file. Both turns returned to idle.

### Links

- <https://github.com/sympoies/nils-cli/issues/5115>
