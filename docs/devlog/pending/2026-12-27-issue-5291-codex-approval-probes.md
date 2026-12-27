## 2026-12-27 - Record the Codex approval connection and request reuse probes
<!-- devlog-id: 2026-12-27-issue-5291-codex-approval-probes -->

### Result

- Recorded P1 through P5 for all three approval methods on each audited Codex
  version in the provider evidence document.

### Why / context

- A second connection could settle an approval. A delayed TUI response also
  lacked a distinct occurrence identifier when the probe reused an id. Both
  findings block the proposed answer path.

### Evidence

- Disposable Codex app-server and TUI pairs on 0.144.1, 0.144.3 and 0.162.1
  with a local scripted tool call. Cross-connection command accepts created the
  marker in all nine trials.

### Links

- <https://github.com/sympoies/nils-cli/issues/5291>
