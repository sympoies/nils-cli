## 2026-12-30 - Check Claude settings before account and authentication restarts
<!-- devlog-id: 2026-12-30-check-claude-settings-before-account-and-authentication-restarts-18f5e047f344a1b4-1cefec -->

### Result

- A missing inbound policy in a settings file now blocks the switch before
  auto-resume cancellation or runtime teardown.

### Why / context

- Account switching and authentication recovery can reach the shared exit guard
  without building a launch plan. The plan still checks the file again because
  it can change after admission.

### Evidence

- Both synthetic lifecycle journals recorded a stop before the fix. All eight
  focused settings tests passed after it, including a successful retry with an
  explicit policy.

### Links

- <https://github.com/sympoies/nils-cli/pull/5514>
