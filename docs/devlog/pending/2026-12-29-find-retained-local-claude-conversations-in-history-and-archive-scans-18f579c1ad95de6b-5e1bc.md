## 2026-12-29 - Find retained local Claude conversations in History and archive scans
<!-- devlog-id: 2026-12-29-find-retained-local-claude-conversations-in-history-and-archive-scans-18f579c1ad95de6b-5e1bc -->

### Result

- Previews show private Claude transcripts. History and archive scans still
  /usr/bin/find them after the session record is gone. History refuses resume because
  it cannot restore the private launch settings.

### Why / context

- A custom endpoint gives each session a separate configuration directory. The
  shared and profile roots missed it, and the directory can outlive the session
  record.

### Evidence

- Synthetic CLI tests reproduced missing previews and zero of five imported
  rows before the fix. The focused local Claude tests now cover those rows,
  catalog refresh, owned directories, scan priority and resume refusal.

### Links

- <https://github.com/sympoies/nils-cli/issues/5451>
