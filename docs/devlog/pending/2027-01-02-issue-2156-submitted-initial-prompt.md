## 2027-01-02 - Bind the submitted initial prompt to one transcript frame
<!-- devlog-id: 2027-01-02-issue-2156-submitted-initial-prompt -->

### Result

- Fresh Claude and Codex terminal starts retain launch identity, submission
  state and the accepted first row in a private receipt. Ordinary input keeps
  its user presentation.

### Why / context

- A retained launch can fail after preparation. Claiming input before paste and
  Enter succeed lets later user text acquire a launch identity. A pinned offset
  and digest keep a transcript rewrite from moving it.

### Evidence

- Synthetic startup tests reproduced a false claim after preparation and a
  missing ordinary receipt. A separate preview test reproduced a missed
  submission on an unchanged transcript.

### Links

- <https://github.com/sympoies/nils-cli/issues/2156>
