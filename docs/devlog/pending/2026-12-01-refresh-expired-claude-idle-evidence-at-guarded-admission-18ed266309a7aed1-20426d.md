## 2026-12-01 - Refresh expired Claude idle evidence at guarded admission
<!-- devlog-id: 2026-12-01-refresh-expired-claude-idle-evidence-at-guarded-admission-18ed266309a7aed1-20426d -->

### Result

- Guarded admission refreshes expired idle evidence and reports persistent
  missing completion in notice and mail audit.

### Why / context

- A stale post-Stop idle sample could suppress the live probe after its
  admission lifetime expired.

### Evidence

- Two regression assertions reproduced the expired-cache refusal and missing
  stall marker on the base revision.

### Links

- <https://github.com/sympoies/nils-cli/issues/4342>
