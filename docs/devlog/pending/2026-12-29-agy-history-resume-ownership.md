## 2026-12-29 - Keep agy account selection and History ownership across resume
<!-- devlog-id: 2026-12-29-agy-history-resume-ownership -->

### Result

- Archive records the launch selection. History follows the active writer and
  then its archive while stopped sources remain.

### Why / context

- A home path alone cannot distinguish the host login from a named login after
  reconfiguration. Several managed IDs can also share one conversation.

### Evidence

- Synthetic tests reproduced a missing account refusal and a History conflict
  with a stopped source before the repair.

### Links

- Refs #4925
