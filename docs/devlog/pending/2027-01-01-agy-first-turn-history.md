## 2027-01-01 - Find the first managed agy turn in a cached history list
<!-- devlog-id: 2027-01-01-agy-first-turn-history -->

### Result

- Exact conversation queries can find a newly written transcript and read both
  messages immediately.

### Why / context

- The catalog used to discard bindings with no history. Retaining their IDs
  lets a query recheck just the matching owners before refreshing the catalog.

### Evidence

- Both exact HTTP queries returned zero rows before the fix. All 49 focused agy
  history and exact lookup tests passed afterward, including unbound and
  reassigned conversations.

### Links

- <https://github.com/sympoies/nils-cli/issues/5583>
