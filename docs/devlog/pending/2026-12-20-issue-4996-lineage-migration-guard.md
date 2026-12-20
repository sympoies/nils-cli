## 2026-12-20 - agent-session guards lineage migration against live sessions
<!-- devlog-id: 2026-12-20-issue-4996-lineage-migration-guard -->

### Result

- Both migration modes name live conversion candidates before backups or
  writes.

### Why / context

- Older per-session heartbeat sidecars reload records on each beat and exit
  once a record uses the new lineage schema. Treat the sidecar and session as
  part of the rollout cutoff.

### Evidence

- All six lineage migration integration tests passed, including the refusal of
  live conversions.

### Links

- <https://github.com/sympoies/nils-cli/issues/4996>
