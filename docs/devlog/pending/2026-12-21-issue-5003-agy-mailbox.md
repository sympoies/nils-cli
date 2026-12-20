## 2026-12-21 - Enable mailbox participation for owned agy sessions
<!-- devlog-id: 2026-12-21-issue-5003-agy-mailbox -->

### Result

- Console start carries the requested agy model, the ACP child receives its
  incarnation-bound mailbox context, and list projects agy turn activity from
  the journal.

### Why / context

- The relay requires a Console ownership grant alongside a ready broker. Direct
  launch only provisions the local broker. The agy child also started with a
  cleared environment, so it could not authenticate its mailbox commands.

### Evidence

- The two-daemon agy_owned_mailbox_round_trip test reproduces dropped model and
  activity fields and unauthorized mailbox commands on the baseline. It passes
  with the fix and observes discovery, a new ACP wake turn, and the report in
  the dispatcher inbox.

### Links

- <https://github.com/sympoies/nils-cli/issues/5003>
