## 2026-12-18 - Add explicit autonomous agy launches
<!-- devlog-id: 2026-12-18-agy-autonomous-launch-profile -->

### Result

- Dispatchers can select an unattended agy worktree session with a verified
  executable, bounded ACP approvals, and a durable profile binding.

### Why / context

- Keep restricted launches as the default and verify customization, credential
  and credit settings at the provider boundary.

### Evidence

- The focused launch checks passed for the unchanged restricted refusal,
  explicit autonomous routing, customization and credential refusals,
  executable preflight, and managed resume.

### Links

- <https://github.com/sympoies/nils-cli/issues/4874>
