## 2026-12-24 - Name the conversation that a recovery did not open
<!-- devlog-id: 2026-12-24-name-unopened-conversation-5166 -->

### Result

- Boot recovery and the maintenance resume actions say when they opened the
  bound conversation although the provider had shown another one. The result,
  the later session view and the text of `list` name that conversation and the
  command that opens it.

### Why / context

- The relaunch retires the observation of the switch, and only the result of
  `resume` carried it. The relaunch now keeps it in the session record, in the
  shared resume path, so every caller shows it.
- The owner of the conversation is read for each view. After a reboot the
  sessions recover one after the other, so an owner that is stopped at the
  relaunch can run a moment later.
- The entry ends when the session follows a switch to any conversation. After
  that, the sentence about the opened conversation is no longer true. The digest
  of a hidden identity depends on the stopped runtime, so it can never match.
- The board omits it, because the board contract excludes the provider
  conversation identity.

### Evidence

- The tests for boot recovery, for the maintenance retry and for the board
  failed before the change. The test for the maintenance termination is built
  only on Linux, so only CI runs it.
- In Codex 0.177.3, `/resume` with an identity opens that conversation. The
  reference of Claude Code documents the same argument.

### Links

- <https://github.com/sympoies/nils-cli/issues/5166>
