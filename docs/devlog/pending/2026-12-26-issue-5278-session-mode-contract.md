## 2026-12-26 - agent-session reports and accepts a session mode
<!-- devlog-id: 2026-12-26-issue-5278-session-mode-contract -->

### Result

- Hosts report the modes of Claude and agy, create accepts session_mode and
  refuses an unsupported one before anything exists, and rows carry
  session_mode. agy rows now report terminal none instead of attachable. Claude
  structured is listed as unsupported.

### Why / context

- The record field mode already means interactive or run, so the new field is
  session_mode. The Claude default is a host file in the state directory so the
  daemon and the CLI read the same value; a default the host cannot serve is
  refused, never replaced by the other mode.

### Evidence

- Integration tests failed on their assertions before the change and pass after
  it, and a golden pins the unchanged Claude launch.

### Links

- <https://github.com/sympoies/nils-cli/issues/5278>
