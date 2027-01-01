## 2027-01-01 - agy prompts settle after the sender stops waiting
<!-- devlog-id: 2027-01-01-issue-5084-agy-late-settlement -->

### Result

- The agy bridge keeps one private proof file for each keyed prompt. Provider
  work, or an ending without work, now settles the exact attempt after the CLI
  send or the mailbox wake stopped waiting. `attempt status` and the
  notification scan read it, and nothing is sent again.
- A frame counts for a prompt only if its first byte arrived while that prompt
  was active. A permission request counts only for the served conversation.

### Why / context

- ACP updates do not name the prompt that they belong to, so the bridge that
  owns the one active request is the only place that can tie late evidence to
  an attempt. The claim holds a random token, and every reader also compares
  the launch and the conversation.
- A bridge that stays up across an upgrade rejects unknown request fields. Each
  launch therefore publishes `agy_delivery_v1`, and a running agy session gets
  late settlement only after its next restart or resume.

### Evidence

- With the provider fixture, 7 of 9 new tests failed before the change, and all
  pass after it. They cover late work, a late ending without work, a late quota
  error, a newer wake generation and evidence of another prompt or
  conversation.
- No live agy account was used. The live wait is measured separately.

### Links

- <https://github.com/sympoies/nils-cli/issues/5084>
