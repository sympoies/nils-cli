## 2026-12-29 - Keep a completed Claude transcript lookup when the scan slice expires
<!-- devlog-id: 2026-12-29-issue-5086-claude-lookup -->

### Result

- Exact prompt discovery checks elapsed time between projects and charges both
  the project and its candidate against the entry limit.

### Why / context

- A deadline check after the final read discarded a verified match even when no
  project remained. An incomplete walk still cannot establish uniqueness.

### Evidence

- Delaying the first read through a new hard link by 350 ms reproduced the
  missing source before the change. The same probe passed afterward at the
  default slice, alongside 15 source and notice tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5086>
