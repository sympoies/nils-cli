## 2026-12-17 - agent-session: resume-move keeps the parent, opener and role
<!-- devlog-id: 2026-12-17-issue-4836-lineage-resume-move -->

### Result

- resume-move export signs the stopped source session's lineage {opener,
  parent, role} into the stop proof. The destination validates it before
  admitting the writer and creates the moved session with it, on the CLI start
  and on a Console-relayed move.
- start --move-id refuses --parent, --no-parent, --role, --forge-initiator and --attest-role, on the local and the Console start.

### Why / context

- Part 5 of #4836: a moved session became a role-less root, and its children
  pointed at a stopped source record.

### Evidence

- The staged Codex move test was red before the change and passes after. Tests
  also cover a tampered proof, a proof without lineage, an unusable lineage
  refused before admission, and the export signing the source lineage.

### Links

- <https://github.com/sympoies/nils-cli/issues/4836>

### Follow-ups

- Both hosts of a move must run a version with the stop-proof lineage: an
  older source's proof is refused by a new destination, and a new proof by an
  older destination.
