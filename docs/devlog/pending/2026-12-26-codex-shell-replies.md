## 2026-12-26 - Run Codex shell replies as user shell commands
<!-- devlog-id: 2026-12-26-codex-shell-replies -->

### Result

- Managed Codex sessions accept POST /sessions/{id}/shell/v1. The daemon sends
  one thread/shellCommand to the attached thread, idle or busy, and never a
  prompt or a paste.
- A session lists codex_shell_v1 in GET /sessions only while its control
  connection is ready and the running Codex is 0.177.3 or later.

### Why / context

- A shell reply (!) sent through the daemon reached the Codex model as an
  ordinary prompt, so no command block appeared.
- Codex runs these commands unsandboxed with its own full access. The route
  keeps the machine bearer, the exact session incarnation and the one-attempt
  receipt rules that agy uses.
- In a busy session the command runs at once inside the active turn. Codex can
  then make one more model request in that turn to read the output.

### Evidence

- Codex 0.177.3 and 0.180.0 app-servers with a synthetic model accepted the
  request from a second connection, idle and busy. An idle command made no
  model request.
- A daemon and Codex terminal on both versions ran each command once for
  repeated requests, idle and busy, with no terminal write. History showed one
  input and output pair for each command.
- A security review found that a timed-out write stayed queued on the
  connection. A failed write now ends the connection.

### Links

- <https://github.com/sympoies/nils-cli/issues/5317>
