## 2026-12-27 - Stop a completed Claude source before a resume move
<!-- devlog-id: 2026-12-27-issue-5374-claude-resume-move-stop -->

### Result

- A completed Claude turn can now stop and export after idle_prompt or a
  qualifying Stop confirmed by native idle.
- Stop still refuses unacknowledged input, background tasks recorded by the
  last Stop and activity that a fresh Claude observation marks unknown.

### Why / context

- Claude records observed completion. Native idle can settle a Stop in the
  activity view while the stored candidate still appears pending. Stop now uses
  the same evidence without changing confidence for other readers.

### Evidence

- Both Claude cases failed before the change. All six focused stop and export
  tests passed afterward, including pending ingress and a completed Codex turn.
- Three stop admission tests reproduced the unsafe cases before the review
  fixes and passed afterward.

### Links

- <https://github.com/sympoies/nils-cli/issues/5374>
