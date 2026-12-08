## 2026-12-07 - Bind the organization as the identity target for org-level reads
<!-- devlog-id: 2026-12-07-issue-4286-org-identity-target -->

### Result

- Organization-level reads (repo list --org <org> and the search org:<org>
  qualifier) now build an organization identity target, so profile selection
  and the App owner check bind to the organization. An organization no profile
  covers fails with the new typed error identity_org_uncovered, and the
  identity audit records the organization as the target. Commands that already
  carry a repository are unchanged.

### Why / context

- Org-level reads previously resolved identity through a repository-shaped
  target, so a principal with one GitHub App profile per organization could not
  select the profile its organization's rule declares, and an uncovered
  organization failed with the misleading repository-shaped
  identity_repository_unknown. The organization is the owner the App owner
  check must bind to; repository-scoped resolution is untouched.

### Evidence

- Recorded the failing acceptance assertions first against the unmodified base
  (red on both the nils-common and forge-cli surfaces), then green after the
  fix.
- cargo fmt --all -- --check, cargo clippy -p nils-forge-cli --all-targets --
  -D warnings, file-size-audit.sh --strict, and docs-prose-audit.sh --strict
  all pass.
- Scoped nextest run of nils-common and forge-cli: 2938 passed, 1 skipped, 0
  failed. The workspace tempdir probe additionally surfaced a pre-existing
  agent-session tmux fixture failure that reproduces on the unmodified base; it
  is unrelated to this change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4286>
