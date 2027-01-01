## 2027-01-01 - agent-hook drops the finish-line, workspace and data-policy commands
<!-- devlog-id: 2027-01-01-issue-3857-agent-hook-command-groups -->

### Result

- Removed `finish-line`, `workspace-lease`, `workspace-recovery`, `data-policy`
  and the hidden contained runner; the names are now unknown subcommands.
- Removed the Git inspection modules, the `git2` dependency and the gate
  wrapper's contained-runner check, which nothing else used.

### Why / context

- Only the retired DSH runtime called these groups. The runtime-kit finish-line
  hooks are separate code and stay.
- State already on hosts under `finish-line/` and `workspace-leases/` is no
  longer read and is not deleted.

### Evidence

- The refusal test failed before the removal and passes after it.
- All `agent-hook` tests and the `agent-session` tests that run the hook
  binary or read its setup results passed on Linux.

### Links

- <https://github.com/sympoies/nils-cli/issues/3857>
