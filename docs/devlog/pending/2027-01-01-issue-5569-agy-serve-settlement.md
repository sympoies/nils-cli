## 2027-01-01 - agy serve receipts need proof of work
<!-- devlog-id: 2027-01-01-issue-5569-agy-serve-settlement -->

### Result

- A keyed agy prompt on the serve route now settles from the proof file of the
  bridge. The receipt names a quota error or another ending without work in
  provider_failure, and late provider work makes it submitted. Lookup, replay
  and settlement give the same result, also after a daemon restart.
- A matching user row in the agy transcript no longer confirms delivery. It
  only adds to the proof of the bridge.

### Why / context

- agy writes the user row before its quota warning. A poll between the two
  recorded a permanent success for a turn that did no work.

### Evidence

- With the provider fixture, 5 new or changed tests failed before the change
  and pass after it. No live agy account was used.

### Links

- <https://github.com/sympoies/nils-cli/issues/5569>
