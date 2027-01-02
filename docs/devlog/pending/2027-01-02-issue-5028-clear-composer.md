## 2027-01-02 - Check the composer before Enter during conversation clear
<!-- devlog-id: 2027-01-02-issue-5028-clear-composer -->

### Result

- Codex and Claude Code verify the native clear command and the first prompt
  after paste. A refusal preserves mixed input and records which step
  completed.

### Why / context

- An empty composer at admission does not rule out typing while the paste
  settles. Replaying the command could submit that input.

### Evidence

- The synthetic post-paste edit failed the zero-key assertion on the original
  send path in clear_initial_prompt_preserves_text_typed_after_paste.

### Links

- <https://github.com/sympoies/nils-cli/issues/5028>
