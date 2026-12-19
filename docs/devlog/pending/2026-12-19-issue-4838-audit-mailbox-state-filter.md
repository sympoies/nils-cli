## 2026-12-19 - agent-session: filter message audit by mailbox state
<!-- devlog-id: 2026-12-19-issue-4838-audit-mailbox-state-filter -->

### Result

- agent-session message audit accepts --mailbox-state
  unread|read|acknowledged|expired (HTTP mailbox_state), filtering projected
  records query-side before pagination so callers that need one state read the
  matching records in one or two pages instead of paging the whole mailbox
  history; the output schema is unchanged and cursors bind the filter.

### Why / context

- Issue #4838: callers that only need unread sessions had to page the entire
  owner mailbox history at 100 records per page, and the non-time ordering of
  audit records made early stop unsafe.

### Evidence

- New CLI acceptance test with a 250-read/3-unread fixture mailbox returns only
  the three unread records in one page; unit tests cover cursor binding,
  invalid values, and filtered paging; full package suite 4126 tests passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4838>
