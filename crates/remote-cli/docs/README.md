# remote-cli command and output reference

```sh
remote-cli exec server --cwd '~/project' -- git status --short
remote-cli exec user@server --sudo --sudo-user operator -- id -u
remote-cli exec server -- printf '%s\n' 'a b' '$HOME' ''
remote-cli shell server --script-file ./check.sh
```

## Command arguments

`exec <host> [options] -- <program> [args...]` takes the host, working directory,
and remote argv as separate arguments. The `--` separator is mandatory.
Everything after it belongs to the remote program, including flags, empty
arguments, whitespace, quotes, dollar signs, and newlines. Quote values in the
calling shell to pass them unchanged. Tools rendering a command for an effect
classifier should retain this order and keep each value as its own argument.

`shell <host> [options] --script-file <file>` sends the local file to the remote
shell on stdin. Use this form when the input is shell syntax.

Both commands accept the options below.

| Option | Behavior |
| --- | --- |
| `--cwd DIR` | Start in the remote home by default. A leading `~/` or `$HOME/` resolves against the SSH user's remote home. The remainder is literal. Relative paths resolve from the login environment's working directory. |
| `--shell SHELL` | Select a remote shell executable for login startup and script interpretation. Defaults to the SSH user's login shell. The shell needs to support POSIX quoting, `-lc`, and `-s`. |
| `--sudo` | Run from the selected directory using `sudo -n --`. Existing sudo policy controls whether elevation succeeds. |
| `--connect-timeout S` | OpenSSH connect timeout in seconds, default `6`. Set `0` for the OpenSSH system default. |
| `--timeout S` | Local wall-clock deadline in seconds, default `40`. Set `0` to disable it. A deadline stops local OpenSSH and its process group. The remote command may continue. |
| `--format text\|json` | Output format, default `text`. |

`exec` also accepts `--sudo-user U` with `--sudo` to select a sudo user and
`--stdin-file FILE` to feed a local file to the command. Exec without a file forwards non-terminal stdin and uses closed input for a
terminal. Input and script files must be regular files. OpenSSH
always uses `BatchMode=yes` and runs without a pseudo-terminal. Each
invocation attempts the operation once. SIGINT, SIGTERM, and SIGHUP stop
the local SSH process group and preserve captured output.

`remote-cli completion bash` and `remote-cli completion zsh` print completions.

## Output and exit status

Text mode writes the captured stdout and stderr to their respective channels
after the session ends. Local and transport failure diagnostics go to stderr.

JSON mode writes one envelope to stdout. The schema is
`cli.remote-cli.exec.v1` or `cli.remote-cli.shell.v1` and the `ok` field reflects
the exit status. `data` carries the fields below.

| Keys | Meaning |
| --- | --- |
| `host`, `requested_cwd`, `argv`, `script_file`, `sudo`, `sudo_user` | Requested inputs. An omitted cwd or sudo user is `null`. Only the applicable one of `argv` and `script_file` is populated. |
| `started_at`, `elapsed_ms`, `connect_timeout_ms`, `timeout_ms` | UTC start timestamp, monotonic elapsed milliseconds, and configured timeouts. |
| `ssh_exit_code`, `timed_out`, `signal` | Local OpenSSH exit code or terminating signal, plus whether the local deadline expired. A signaled process has a `null` SSH exit code. |
| `interrupted_by_signal` | Signal received by remote-cli when it stops local OpenSSH. Omitted outside interruptions. |
| `stdout`, `stderr` | Captured output, including partial output after failures. Non-UTF-8 bytes are replaced in JSON. |
| `remote_outcome` | `succeeded`, `failed`, or `unknown`. A connection failure, disconnect, or local deadline can leave the outcome unknown. |

The JSON result contains the supplied argv and command output. Keep
credentials out of arguments and avoid writing secrets to the captured streams.

| Exit status    | JSON error code                       | Meaning                                                                                               |
| -------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `0`            |                                       | Remote operation succeeded.                                                                           |
| Remote status  | `remote-exit`                         | Remote operation returned a nonzero status, including `124` or `255`.                                 |
| `255`          | `ssh-transport`                       | OpenSSH reported a connection or session error and did not confirm a remote exit of `255`.            |
| `124`          | `deadline-exceeded`                   | The local deadline expired.                                                                           |
| `128 + signal` | `interrupted`                         | The CLI received SIGINT, SIGTERM, or SIGHUP and stopped local OpenSSH. The remote outcome is unknown. |
| `128 + signal` | `ssh-signaled`                        | The local OpenSSH process was terminated by a signal before the deadline.                             |
| `64`           | `parse-error` or `unknown-subcommand` | CLI usage error, with schema `cli.remote-cli.error.v1`.                                               |
| `65`           | `input-file`                          | The input file could not be opened as a regular file.                                                 |
| `69`           | `ssh-unavailable`                     | The local SSH client could not be started.                                                            |
| `1`            | `local-io`                            | Local setup or capture failed.                                                                        |

A failed JSON envelope includes `error.code` and `error.message`. CLI parsing
and local setup errors can omit `data`.

## Crew routing (`crew resolve`)

```sh
remote-cli crew resolve server
remote-cli --format json crew resolve server
```

`crew resolve <target>` asks a crew ssh service which route a host alias has
and validates the answer. It is read-only: it never starts `ssh`, never opens a
connection to the target, and `exec` and `shell` are unaffected.

The operator, not the caller, supplies the service through the environment:

| Variable | Meaning |
| --- | --- |
| `REMOTE_CLI_CREW_URL` | Base URL of the crew service. It must use `https`; plain `http` is accepted only toward a loopback host. Userinfo, a query string, and a fragment are refused. |
| `REMOTE_CLI_CREW_FROM` | The caller's `from` selector, made of `A-Z a-z 0-9 . _ -`. It is never a CLI flag, so a caller cannot choose another one. |
| `REMOTE_CLI_CREW_TOKEN_FILE` | File holding the bearer token sent to the service. The token and the file path never appear in output. |

The command lists `GET /v1/ssh/hosts` and keeps the entries whose `from` equals
the configured selector and whose `alias` equals the target; none or several
refuse. It then fetches `GET /v1/ssh/config?from=<selector>` and requires:

- a `text/plain` body and an `X-Crew-Ssh-Revision` header, recorded as
  `config_revision`;
- one non-empty `inventory_pin` in the host list. When the config response also
  carries `X-Crew-Ssh-Inventory-Pin`, the two values must be equal;
- a `host_key` of the form `SHA256:<unpadded base64>`. The wrapper verifies the
  fingerprint itself in a later step; this command only checks its form;
- config that uses only allowlisted directives, never sets
  `UserKnownHostsFile` or `GlobalKnownHostsFile` (the wrapper owns them), never
  runs a local command or includes other files, keeps `StrictHostKeyChecking`
  at `yes`, and sets a `HostKeyAlias` for the alias.

Requests do not follow redirects and time out after 5 seconds to connect and 10
seconds in total. There is no fallback to `~/.ssh/config`, raw `ssh`, or a
cached config. Output never contains the config text, the service URL, the
token, or response bodies.

JSON mode uses the schema `cli.remote-cli.crew-resolve.v1`; `data` holds
`target`, `alias`, `from`, `inventory_pin`, `config_revision`, and `host_key`.
Text mode prints the same values, one `name: value` per line.

| Exit status | JSON error code | Meaning |
| --- | --- | --- |
| `64` | `crew-env` | A variable above is missing or invalid, or the token file is unreadable. |
| `69` | `crew-denied` | The service answered `400` for the host list or config request. |
| `69` | `crew-error` | Any other non-2xx status, including a redirect. |
| `69` | `crew-unreachable` | Connection, read, or timeout failure. |
| `65` | `crew-invalid` | Malformed JSON, missing or empty required field or header, or oversized body. |
| `65` | `crew-no-route` / `crew-ambiguous-route` | Zero or several host-list entries match the target. |
| `65` | `crew-inventory-mismatch` | The two responses name different inventory pins. |
| `65` | `crew-config-rejected` | The config failed validation above. |
| `65` | `crew-host-key-unsupported` | `host_key` is not a `SHA256:` fingerprint. |
