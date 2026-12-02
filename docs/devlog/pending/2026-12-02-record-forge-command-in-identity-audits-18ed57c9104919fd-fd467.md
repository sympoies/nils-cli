## 2026-12-02 - Record forge command in identity audits
<!-- devlog-id: 2026-12-02-record-forge-command-in-identity-audits-18ed57c9104919fd-fd467 -->

### Result

- Identity audit rows include the parsed command path, and usage groups by
  command.

### Why / context

- Command attribution makes provider call usage distinguishable without
  recording arguments.

### Evidence

- Synthetic provider and audit fixtures cover command attribution and older
  rows.

### Links

- <https://github.com/sympoies/nils-cli/issues/4353>
