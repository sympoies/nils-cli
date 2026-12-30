## 2026-12-30 - agy bridge drains queued turn records before exit
<!-- devlog-id: 2026-12-30-agy-drain-projection-before-exit -->

### Result

- bridge() now waits for the projector thread to land queued turn records
  before returning, bounded by a 30s drain limit
- on drain timeout the bridge reports the unwritten records on stderr and still
  exits with the original result

### Why / context

- the projector thread was dropped without a handle, so process exit could kill
  it mid-retry and lose the last turn

### Evidence

- agy::turn_tests::a_provider_exit_after_a_turn_result_still_records_the_turn
  and a_drain_limit_that_elapses_still_exits_without_the_record

### Links

- Fixes #5228
