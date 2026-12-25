## 2026-12-25 - Guarded Claude sends keep a composer conflict
<!-- devlog-id: 2026-12-25-issue-5229-composer-conflict -->

### Result

- A readable composer conflict in a guarded Claude send is now terminal: no
  later Enter, first or retry, is sent

### Why / context

- Several guard reads could see changed input and then forget it, so a later
  failed pane read let Enter through: the settle read, both idle-boundary reads
  and the reads that prove a wrapped paste or a paste marker
- Every read now records a conflict on the send, and every Enter checks it

### Evidence

- Deterministic tests for each path failed before the fix and pass with it

### Links

- <https://github.com/sympoies/nils-cli/issues/5229>
