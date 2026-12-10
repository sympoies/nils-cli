## 2026-12-11 - tmux fixture consumes the provider transport under ambient keys
<!-- devlog-id: 2026-12-11-issue-4603-tmux-ambient-provider-keys -->

### Result

- fake_tmux new-session now reads and unlinks the
  AGENT_SESSION_PRIVATE_PROVIDER_ENV transport like held-launch.sh, so tmux
  fixture resumes complete whether or not the ambient environment carries
  provider keys; a new regression test drives a resume under a provider key and
  asserts no transport file is left behind.

### Why / context

- Every claude tmux fixture launch goes through the provider-environment
  consume handshake; with any of the four provider keys set in the ambient
  environment the fixture never consumed the transport, so resumes failed with
  command-timeout and the whole fixture family was red on keyed machines.

### Evidence

- nextest with the two issue-named tests plus the new regression test: 0/3 pass
  before the fix (command-timeout, provider environment was not consumed, exit
  100), 3/3 pass after the fix with keys set and with all keys unset; the full
  local-fast gate passed in a CI-equivalent clean environment (3927/3927
  package tests).

### Links

- <https://github.com/sympoies/nils-cli/issues/4603>
