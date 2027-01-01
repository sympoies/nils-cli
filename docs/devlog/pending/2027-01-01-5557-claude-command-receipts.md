## 2027-01-01 - Confirm Claude slash command delivery from fresh input rows
<!-- devlog-id: 2027-01-01-5557-claude-command-receipts -->

### Result

- A keyed owner command can reach submitted on the initial POST, lookup or
  settlement when Claude records one exact command row. Delivery does not
  establish the active model.

### Why / context

- The terminal can miss the composer clearing. A verified absence before the
  first paste permits checking a newly created transcript, while an incomplete
  search cannot establish freshness.

### Evidence

- The daemon regression returned unknown for a late model command on the
  baseline. Focused tests confirmed first-file POST, late lookup, settlement,
  and distinct row ownership.

### Links

- <https://github.com/sympoies/nils-cli/issues/5557>
