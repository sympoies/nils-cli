## 2026-12-24 - Admission reads the tmux session listing with a separator tmux keeps
<!-- devlog-id: 2026-12-24-issue-5180-tmux-listing-separator -->

### Result

- list_tmux_sessions now requests and parses a space-separated session listing,
  and diagnose reports unknown_sessions beside active_sessions.

### Why / context

- tmux rewrites a literal tab in expanded -F output to _ for a client that is
  not in UTF-8 mode. The admission probe pins LC_ALL=C, so every caller without
  TMUX set - the daemon and anything a service manager starts - read one
  unparsable field per line, treated every candidate as unknown liveness, and
  counted stopped records against the limit. TMUX_RUNTIME_IDENTITY_FORMAT
  already moved to a space for this reason.

### Evidence

- cargo test -p nils-agent-session --test integration (admission and diagnose)
  passes 24/24; the new regression test fails 2 vs 1 on the pre-fix code and
  passes after; cargo fmt, cargo clippy -D warnings and the strict repository
  audits pass. A throwaway tmux server on tmux 3.6 confirms the tab becomes _
  without TMUX and survives as a space.

### Links

- <https://github.com/sympoies/nils-cli/issues/5180>
