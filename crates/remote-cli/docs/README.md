# remote-cli command and output reference

```sh
remote-cli exec server --cwd '~/project' -- git status --short
remote-cli exec user@server --sudo --sudo-user operator -- id -u
remote-cli exec server -- printf '%s\n' 'a b' '$HOME' ''
remote-cli shell server --script-file ./check.sh
remote-cli exec server --via crew -- uname -s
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
| `--via crew` | Resolve the host through the crew ssh service and run OpenSSH with its verified config. See [Crew execution](#crew-execution---via-crew). Off by default; without it the OpenSSH arguments are unchanged. |
| `--connect-timeout S` | OpenSSH connect timeout in seconds, default `6`. Set `0` for the OpenSSH system default. Not accepted with `--via crew`, where the crew config sets it. |
| `--timeout S` | Local wall-clock deadline in seconds, default `40`. Set `0` to disable it. A deadline stops local OpenSSH and terminates the remote command's process group. See [Deadlines and long commands](#deadlines-and-long-commands). |
| `--format text\|json` | Output format, default `text`. |

`exec` also accepts `--sudo-user U` with `--sudo` to select a sudo user and
`--stdin-file FILE` to feed a local file to the command. Exec without a file forwards non-terminal stdin and uses closed input for a
terminal. Input and script files must be regular files. OpenSSH
always uses `BatchMode=yes` and runs without a pseudo-terminal. Each
invocation attempts the operation once. SIGINT, SIGTERM, and SIGHUP stop
the local SSH process group and preserve captured output.

`remote-cli completion bash` and `remote-cli completion zsh` print completions.

## Deadlines and long commands

The default deadline of 40 seconds is meant to fail fast on a hang. Give a test,
build or validation run a `--timeout` well above its expected duration, for
example `--timeout 1800`. When a supervised background job already bounds the
run, use `--timeout 0`.

When the deadline expires, remote-cli stops local OpenSSH and then sends one
more request over the same route. That request finds the process group of this
run by a random marker, sends it SIGTERM, and sends SIGKILL about one second
later if a member is still alive. It never repeats the command. The request
takes at most 10 seconds, connection included, and adds to the total run time
but not to `elapsed_ms`.

The result says whether termination was confirmed:

- **Confirmed:** when the request started, every process traced to the command was
  in its process group, and the remote process list no longer shows a live
  member of that group.
- **Unconfirmed:** anything else, so check the host before retrying. The remote
  command may still be running. Causes include a lost connection, a command that
  already ended, a remote host that hides the processes of other users, and one
  without `awk` or a `ps` that supports `-A -ww -o`.

Only the process group of this run is signaled. A command that puts its work in
another group, as GNU `timeout` and `setsid` do, can therefore survive and is
reported as unconfirmed. The request runs as the SSH user, without `--sudo`, so
a command started with `--sudo` usually survives too and is reported the same
way.

Processes are traced by parent and, on Linux, by session. A process that left the
group cannot be traced once it is orphaned and has its own session, as a daemon
does. On macOS, being orphaned is enough, because `ps` does not report sessions
there. Such a process can survive a confirmed termination.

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
| `remote_termination` | `confirmed` or `unconfirmed`. Present only after the local deadline expired. |
| `route_alias`, `crew_from`, `inventory_pin`, `config_revision` | Route provenance, present only with `--via crew`. |

The JSON result contains the supplied argv and command output. Keep
credentials out of arguments and avoid writing secrets to the captured streams.

| Exit status    | JSON error code                       | Meaning                                                                                               |
| -------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `0`            |                                       | Remote operation succeeded.                                                                           |
| Remote status  | `remote-exit`                         | Remote operation returned a nonzero status, including `124` or `255`.                                 |
| `255`          | `ssh-transport`                       | OpenSSH reported a connection or session error and did not confirm a remote exit of `255`.            |
| `124`          | `deadline-exceeded`                   | The local deadline expired. The message says whether remote termination was confirmed.                |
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

The command lists `GET /v1/ssh/hosts` (`crew.ssh-hosts.v1`) and keeps the entries whose `from` equals
the configured selector and whose `name` equals the target; none or several
refuse. It then fetches `GET /v1/ssh/config?from=<selector>` and requires:

- the list names `schema_version` `crew.ssh-hosts.v1`. A missing or other
  version is `crew-schema-unsupported`, refused before the fields are
  validated, because another contract version may use other field names;
- `expires_at` is an RFC 3339 time that has not passed. A past, missing or
  unreadable expiry is `crew-list-expired`: the error says the crew inventory
  refresh is overdue, so a stale list is not mistaken for a host or key
  problem. Only for a past expiry does it also name the expiry time;
- a `text/plain` body and an `X-Crew-Ssh-Revision` header, recorded as
  `config_revision`;
- a non-empty `sources.inventory_pin` in the host list. When the config response also
  carries `X-Crew-Ssh-Inventory-Pin`, the two values must be equal;
- a `host_key` object with a `type`, for example `ssh-ed25519`, and a
  `fingerprint` of the form `SHA256:<unpadded base64>`. The wrapper verifies
  both itself when running with `--via crew`; `resolve` only checks their form;
- config that uses only allowlisted directives, never sets
  `UserKnownHostsFile`, `GlobalKnownHostsFile`, `IdentityFile` or
  `IdentitiesOnly` (the wrapper owns them), and never runs a local command or
  includes other files;
- an effective config for the alias, taking the first value in file order as
  OpenSSH does, with `BatchMode yes`, `StrictHostKeyChecking yes`,
  `UpdateHostKeys no`, a positive `ConnectTimeout` and a `HostKeyAlias`. The
  wrapper cannot override crew's values, so it refuses a config that does not
  already set them. `HostName` (default: the alias), `HostKeyAlias` and
  `Port` (default `22`) must be plain names and numbers: no `%` tokens, quotes,
  commas, wildcards or whitespace. A `HostKeyAlias` set in a `Host *` block is
  not necessarily per host; the effective value is what is pinned;
- no value containing `$`, because ssh expands the environment in some of
  them, no whitespace other than space and tab (ssh would read it as part of
  a word), and no `@` in `Host` patterns. A route alias must be a plain host
  label (no `user@` part, no leading `-`), since ssh splits `user@` off the
  destination before it matches `Host` blocks; such an alias is
  `crew-invalid`.

Requests do not follow redirects and time out after 5 seconds to connect and 10
seconds in total. There is no fallback to raw `ssh` or a cached config, and
`crew resolve` does not read the local ssh configuration. Output never contains
the config text, the service URL, the token, or response bodies.

JSON mode uses the schema `cli.remote-cli.crew-resolve.v1`; `data` holds
`target`, `alias`, `from`, `inventory_pin`, `config_revision`, `host_key` (the
fingerprint), and `host_key_type`. `alias` is the `name` of the host-list entry.
Text mode prints the same values, one `name: value` per line.

| Exit status | JSON error code | Meaning |
| --- | --- | --- |
| `64` | `crew-env` | A variable above is missing or invalid, or the token file is unreadable. |
| `69` | `crew-denied` | The service answered `400` for the host list or config request. |
| `69` | `crew-error` | Any other non-2xx status, including a redirect. |
| `69` | `crew-unreachable` | Connection, read, or timeout failure. |
| `65` | `crew-invalid` | Malformed JSON, missing or empty required field or header, or oversized body. |
| `65` | `crew-schema-unsupported` | The host list's `schema_version` is missing or is not `crew.ssh-hosts.v1`. |
| `65` | `crew-list-expired` | `expires_at` is in the past, missing or unreadable. The error says the inventory refresh is overdue and names a past expiry time. |
| `65` | `crew-no-route` / `crew-ambiguous-route` | Zero or several host-list entries match the target. |
| `65` | `crew-inventory-mismatch` | The two responses name different inventory pins. |
| `65` | `crew-config-rejected` | The config failed validation above. |
| `65` | `crew-host-key-unsupported` | `host_key.fingerprint` is not a `SHA256:` fingerprint. |

## Crew execution (`--via crew`)

```sh
remote-cli exec server --via crew -- uname -s
remote-cli shell server --via crew --script-file ./check.sh
```

With `--via crew`, `exec` and `shell` resolve the host exactly as
`crew resolve` does, using the same `REMOTE_CLI_CREW_*` variables, and `host`
has to be a crew alias. On top of the `crew resolve` checks, the matched host
entry's `purposes` must list the purpose the subcommand runs: `exec` for
`exec --via crew`, `shell` for `shell --via crew`. One purpose does not imply
the other, the purpose is never taken from a jump host, and `crew resolve`
does not check purposes at all. Before OpenSSH starts, every step below must
succeed; any failure ends the run with a fixed error, never starts the ssh
login, and never falls back to plain `ssh` or a cached config. From the local
ssh configuration only the identity settings are read.

1. Resolve and validate the route and config (see above), including the
   purpose check.
2. Read the alias's [identity settings](#identity-settings) from the local ssh
   configuration.
3. Scan the effective `HostName` and `Port` with `ssh-keyscan`, hash each
   scanned public key and keep only the key whose type and `SHA256:` fingerprint
   equal crew's. The scanner's exit status is not trusted: ssh-keyscan can exit
   non-zero while still printing a valid key. No key at all is
   `crew-host-key-scan-failed`; keys that all differ in type or fingerprint are
   `crew-host-key-mismatch`. The scan is bounded by the config's
   `ConnectTimeout`.
4. Write a private directory (mode `0700`, files `0600`) with the crew config
   verbatim, followed by one `Host *` block that adds only `UserKnownHostsFile`
   (a file holding the single verified key under the effective `HostKeyAlias`),
   `GlobalKnownHostsFile /dev/null`, and the `IdentityFile` and
   `IdentitiesOnly` values from step 2. OpenSSH keeps the first value it finds,
   so crew's directives stay in force.
5. Run `ssh -F <file> -T [-n] -- <alias> <command>`. No `-o` option is used,
   OpenSSH ignores the user and system `ssh_config`, and the destination
   follows `--`. The directory is removed on success, failure, the local
   deadline and handled interruptions.

Every `REMOTE_CLI_CREW_*` variable is removed from the environment of
`ssh-keyscan` and `ssh`, `ssh -G` included, so no diagnostic can echo them.

### Identity settings

Keys and their paths stay on the client, so crew never sends them. The wrapper
runs `ssh -T -G -- <alias>` without stdin, for at most 5 seconds. This prints the
effective local settings and does not connect. Like plain `ssh`, it evaluates
the `Match exec` rules in your own ssh configuration, which run local commands.

- Only `IdentityFile` and `IdentitiesOnly` are read. The destination, user, port
  and host key come only from crew, whatever a local entry for the alias says.
- `IdentityFile` values keep their order and are copied literally. A leading
  `~/` and the value `none` are allowed. A value with `%`, `$`, `"`, a backslash
  or a control character is refused, and so is one that is not UTF-8.
- An alias without a local entry gets OpenSSH's default identity files. OpenSSH
  prints `no such identity` for each configured file that does not exist.
- An ssh-agent keeps working, within `IdentitiesOnly`.
- `IdentityAgent` and `CertificateFile` are not copied. A host that logs in only
  through one of them fails on the crew route.

If `ssh -G` cannot run, fails, times out or prints unusable values, the run ends
with `crew-local-identity`. The error names the alias, never a path.

The JSON result keeps the `exec` and `shell` schemas and adds the provenance
fields listed above. `connect_timeout_ms` is the crew config's value. Output
never contains the config text, the private path (it appears as
`<crew-config>` in captured ssh stderr), the service URL or the token. A local
identity path appears as `<identity-file>` in captured stderr, also where the
remote command printed the same path. The private directory is not cleaned up if
remote-cli is killed with SIGKILL.

Additional exit codes on this path, besides those of `crew resolve`:

| Exit status | JSON error code | Meaning |
| --- | --- | --- |
| `65` | `crew-purpose-not-listed` | The matched host entry does not list the purpose the subcommand runs (`exec` or `shell`). |
| `69` | `crew-local-identity` | `ssh -G` could not run, failed, timed out, or printed identity settings that cannot be copied. |
| `65` | `crew-host-key-mismatch` | No scanned key has both crew's key type and its `SHA256:` fingerprint. |
| `69` | `crew-host-key-scan-failed` | `ssh-keyscan` could not run, timed out, or printed no usable key. |
| `1` | `local-io` | The private directory or its files could not be created. |
