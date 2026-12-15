## 2026-12-15 - Guarded mailbox text wake for attach records with a legacy reason
<!-- devlog-id: 2026-12-15-issue-4277-legacy-attach-reason -->

### Result

- Reason::parse keeps a reason string this build does not name as Unrecognized
  instead of dropping the record, so an attach record an older build wrote
  still reads as not-attached.
- mailbox_text_reason permits the guarded text wake for a recorded legacy
  reason (notice-receiver-not-attached), the delivered receipt carries that
  detail, and the typed refusal reports the recorded reason verbatim instead of
  unrecorded.

### Why / context

- An older build recorded writers-disabled, a reason the current build renamed;
  read() rejected the unknown string, the wake was deferred as
  notice-runtime-unavailable, and refusal reported unrecorded (#4277).

### Evidence

- Red-first targeted tests recorded before the fix:
  claude_unrecognized_attach_reason_still_permits_the_guarded_text_wake,
  claude_unrecognized_attach_reason_delivers_the_guarded_text_wake,
  claude_notice_unattached_session_refuses_with_a_typed_reason;
  claude_attach_record_with_invalid_schema_state_or_unreadable_file_keeps_current_behaviour
  pins the unchanged behaviour for a wrong schema, a wrong state and an
  unreadable file.

### Links

- Refs #4277
