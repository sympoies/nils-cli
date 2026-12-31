## 2027-01-01 - Protect evidence records from partial and overlapping writes
<!-- devlog-id: 2027-01-01-protect-evidence-records-from-partial-and-overlapping-writes-18f667cb6529bce0-12bb9 -->

### Result

- All evidence writers lock a stable sibling file and atomically replace the
  JSON. A competing writer reports record-busy and can retry.

### Why / context

- A direct write could truncate earlier evidence. Two updates from the same
  snapshot could silently discard an acknowledged append or delivery binding.

### Evidence

- Three regressions failed before the repair and passed afterward. They limit
  the child file size and interleave a second command inside the first update.

### Links

- <https://github.com/sympoies/nils-cli/pull/5641>
