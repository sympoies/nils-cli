## 2026-12-26 - Claude account switches reach the relaunched runtime
<!-- devlog-id: 2026-12-26-5284-bound-account-dir-wins -->

### Result

- A Claude session with an account binding and no launch profile now takes its
  provider config directory from the binding, so an account switch reaches the
  next launch instead of only the record.
- New imports and cross-host moves no longer freeze the admitting account
  directory in the launch-profile runtime field; a relaunch repairs a record
  that already holds one.
- The Claude account view no longer reports bound while the directory handed to
  the runtime differs from the bound account's directory; it reports the
  existing failed state with a runtime directory mismatch reason.

### Why / context

- The launch-profile runtime field is declared as the root owned by the
  selected launch profile, but the import and move paths used it to carry a
  bound Claude account directory. Every reader of the effective directory
  preferred it over the binding, so a switch updated the binding and left the
  runtime on the old account.
- One owner now decides the directory: a real launch profile keeps its declared
  root, an applied binding outranks a directory frozen at import or move time,
  and every other record keeps the recorded root.

### Evidence

- Focused before/after runs of the imported switch, the unapplied binding and
  the launch-profile guard are recorded under the Tier A evidence directory for
  Refs #5284.

### Links

- Refs #5284
