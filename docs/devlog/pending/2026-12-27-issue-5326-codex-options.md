## 2026-12-27 - Managed Codex sessions accept only options and their values
<!-- devlog-id: 2026-12-27-issue-5326-codex-options -->

### Result

- Codex starts and resume checks return reserved-agent-arg for other arguments.
  Stopped sessions with invalid stored arguments report session-not-resumable.

### Why / context

- The CLI and serve API use the same argument rule. Session resume uses
  agent-session start --resume.

### Evidence

- All 21 focused tests passed, including exact argument preservation,
  preflight, Console replay and stored session checks.

### Links

- <https://github.com/sympoies/nils-cli/issues/5326>
