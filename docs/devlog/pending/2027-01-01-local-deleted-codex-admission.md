## 2027-01-01 - Admit a deleted Codex conversation once on the local CLI
<!-- devlog-id: 2027-01-01-local-deleted-codex-admission -->

### Result

- Local resume verifies guarded deletion evidence and the exact rollout. A
  registry claim spends the evidence before creation, including when the launch
  result is lost.

### Why / context

- A stopped broker alone cannot exclude a newer writer. Broker provisioning and
  revocation retire superseded authority, and guarded admission rechecks the
  selection after preparation.

### Evidence

- Both synthetic guarded deletion journeys first failed at preflight with
  resume-source-unknown. They now reopen the original conversation under a new
  ID. Competing starts produced one launch.

### Links

- <https://github.com/sympoies/nils-cli/issues/5315>

### Follow-ups

- Verify earlier turns with a disposable session on a released build.
