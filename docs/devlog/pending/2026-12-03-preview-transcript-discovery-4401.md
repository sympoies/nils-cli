## 2026-12-03 - Agent-session previews avoid repeated transcript discovery
<!-- devlog-id: 2026-12-03-preview-transcript-discovery-4401 -->

### Result

- Unchanged previews reuse a verified transcript selection and read rows
  through the existing parsers.

### Why / context

- Synthetic profiling located more than 97% of transcript bytes in
  unrelated-session discovery.

### Evidence

- Compared synthetic Codex and Claude histories with 3,000 unrelated
  transcripts. Warm previews cleared the 10× transcript I/O reduction target.
- Tested full discovery after replacement, truncation, rotation, and addition
  of a transcript.

### Links

- <https://github.com/sympoies/nils-cli/issues/4401>
