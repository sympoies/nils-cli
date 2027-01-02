## 2027-01-02 - Require the notice summary flag
<!-- devlog-id: 2027-01-02-require-notice-summary -->

### Result

- agent-session notice requires --summary for every kind; omitting it is
  refused as notice-summary-required with exit 2 before body reading, target
  lookup, idempotency claiming or delivery.
- Deleted the body-only fallback branch, its external retention row and the
  sender-migration section of the notice specification; every in-repository
  caller and both completion assets now carry the flag.

### Why / context

- The notice specification retires the body-only writer form once the sender
  migration window closes. This slice performs that removal, so the
  specification's final behavior is the only behavior.

### Evidence

- A new contract test refuses an absent body file, a non-UTF-8 --body-file -
  and a non-UTF-8 --text-stdin, and asserts the state directory is never
  created.
- The internal mailbox wake envelope fixture is unchanged; only the
  summary_encoding rows moved.

### Links

- <https://github.com/sympoies/nils-cli/issues/5424>
