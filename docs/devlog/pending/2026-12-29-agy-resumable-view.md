## 2026-12-29 - agent-session: stopped agy sessions report resumable from the agy launch plan
<!-- devlog-id: 2026-12-29-agy-resumable-view -->

### Result

- Stopped agy sessions with a published conversation now report resumable=true
  in the session view and glance; without one they report false.

### Why / context

- The view flag went through validate_resume_metadata, which always refuses
  agy, while resume itself admits stopped interactive agy sessions through
  agy::resume::launch_plan.

### Evidence

- New resumability unit tests (red before the fix); existing agy resume harness
  tests pass, including restart staying withheld.

### Links

- Fixes #5461
