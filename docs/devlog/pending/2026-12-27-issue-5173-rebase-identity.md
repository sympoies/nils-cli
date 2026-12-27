## 2026-12-27 - Signed replay follows commit identity selection
<!-- devlog-id: 2026-12-27-issue-5173-rebase-identity -->

### Result

- Replay and continuation use the configured Git committer and signer when no
  forge policy applies. They report authenticated signing only for a selected
  profile.

### Why / context

- Replay converted a valid absence of authorization into a policy error after
  the shared commit gate had already allowed the operation.

### Evidence

- Both missing-policy and unasserted warning cases failed before the change.
  CLI tests verified signed replay, conflict continuation, original authors,
  policy refusals and retained state after signing failure.

### Links

- <https://github.com/sympoies/nils-cli/issues/5173>
