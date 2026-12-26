## 2026-12-26 - Claude account switches reach the relaunched runtime
<!-- devlog-id: 2026-12-26-5284-bound-account-dir-wins -->

### Result

- The provider config directory a session runtime receives is now decided in
  one place: the directory recorded on the record, or the applied Claude
  account binding while the record names none. An account switch reaches the
  next launch instead of only the record.
- New imports and cross-host moves no longer freeze the admitting account
  directory in the launch-profile runtime field; a relaunch repairs a record
  that already holds one.
- The Claude account view no longer reports bound while the directory the
  runtime runs in differs from the bound account's directory; it reports the
  existing failed state with a runtime directory mismatch reason. Resume and
  cross-host move admission accept that one reason in that failed state only,
  because the relaunch that repairs the record is only reachable through them.
  A session that cannot use an account at all keeps being refused.

### Why / context

- The launch-profile runtime field is declared as the root owned by the
  selected launch profile, but the import and move paths used it to carry a
  bound Claude account directory. A switch updated the binding and left the
  runtime on the old account, while the view still reported the new account.
- Letting the binding outrank the recorded directory instead would have hidden
  that mismatch, because the view then compares the binding with itself, and
  would have dropped the binding for a launch profile that recorded no
  directory. Repairing the record at its relaunch keeps one reading path and
  still reports the disagreement until the repair lands.

### Evidence

- Focused before/after runs of the imported switch, a record frozen beside an
  applied binding, a launch profile with no recorded directory, and the
  launch-profile and Codex guards are recorded under the Tier A evidence
  directory for Refs #5284.

### Links

- Refs #5284
