## 2026-12-20 - agent-session: launch previews include agy sessions
<!-- devlog-id: 2026-12-20-issue-4927-agy-launch-previews -->

### Result

- GET /history/sessions now projects the latest user request as
  last_user_prompt_preview for bound agy sessions, from the same
  transcript_full.jsonl rows and the same projection #4914 fixed for the
  messages route.
- The preview shares the Claude/Codex bounded tail window, per-session byte
  budget and preview cache; incomplete trailing rows never become the preview,
  and the cutoff/notice-binding path stays a no-op for agy.

### Why / context

- #4927: the launch preview list skipped agy sessions, so bound agy sessions
  showed no prompt preview in the Console list; serve-history-v1.md documented
  the omission.

### Evidence

- Focused nextest run of the agy and preview lib tests passes (122 tests),
  including the new agy_launch_preview_projects_the_latest_user_request and the
  updated privacy canary, both red with a null preview before the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4927>
