## 2026-12-11 - agent-session shell_command history row class contract (#4623)
<!-- devlog-id: 2026-12-11-shell-command-row-class-contract -->

### Result

- Froze the shell_command row class contract: row_class shell_command with a
  closed shell_command object, phase input or output, command on input, stdout,
  stderr and truncated on output, text equal to the command on input and empty
  on output
- Documented the exact Claude input and output tag forms, the 65,536 scalar
  bounds, the fail-closed handling of malformed markup, and the unrecognizable
  busy-session enqueue as a known gap

### Why / context

- Claude shell-escape rows reach history consumers as raw harness tags and can
  count as human prompts; consumers need one display class

### Evidence

- Fixture row_schema validated against its valid_rows, invalid_rows and
  shell_commands expectations with a Draft 2020-12 validator

### Links

- <https://github.com/sympoies/nils-cli/issues/4623>

### Follow-ups

- Implementation lands in a second PR branched from this contract merge
