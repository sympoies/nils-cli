## 2026-12-08 - agy bridge binding no longer refused on a stale pane process group
<!-- devlog-id: 2026-12-08-agy-pane-group-settle-4520 -->

### Result

- tmux launch persists the pane process group only after the pane leads it, so
  the agy bridge binding check no longer compares against a pre-setsid group

### Why / context

- tmux reports pane_pid when it forks the pane; reading getpgid then could
  return the server's group, which was persisted and later refused. The
  comparison in the bridge binding is unchanged: a genuinely different group is
  still refused

### Evidence

- Tier A: settle tests failed by assertion before the fix (red.log retained)
  and pass after; a different persisted group is still refused by
  agy::tests::the_bridge_binding_is_refused_for_a_different_process_group
- tempdir-leak-probe on -p nils-agent-session agy:: clean in 10 of 10
  consecutive runs

### Links

- sympoies/nils-cli#4520
