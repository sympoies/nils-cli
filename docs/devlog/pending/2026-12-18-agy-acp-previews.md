## 2026-12-18 - Keep agy ACP replies and model selection visible
<!-- devlog-id: 2026-12-18-agy-acp-previews -->

### Result

- History and previews read the full bound transcript and show tool names.
  Launch records the selected model and refresh reads completed planner
  metadata.

### Why / context

- The compact log can cut off the request delimiter. The ACP model option can
  name a family while the session identifies a concrete model.

### Evidence

- A disposable agy 1.6.0 probe reproduced the missing delimiter and confirmed
  the completed planner reply at turn end (#4914).
