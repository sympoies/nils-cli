## 2026-12-31 - Bind review depth and high-tier reverse checks to provider revisions
<!-- devlog-id: 2026-12-31-review-depth-admission -->

### Result

- Enrolled medium and high reviews can record an assigned full or repair
  comparison. Both merge routes verify high-tier reverse evidence against the
  original and subsequent revisions.
- Review statistics separate historical replay from recorded tiers and expose
  elapsed time, daily stops and missing evidence.

### Why / context

- A writer can see a different provider response. An unrelated repair can
  preserve a reverse check only while every named file still matches.

### Evidence

- Synthetic provider tests reproduced both merge routes admitting a high PR
  without a reverse check. Fixtures cover assignment, repair lineage, file
  freshness, rollback and retained record digests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250>
