## 2027-01-01 - Remove duplicate provider registrations during reviewed setup
<!-- devlog-id: 2027-01-01-agent-hook-selector-cleanup-5417 -->

### Result

- Reviewed setup leaves one current Claude permission dispatcher and forwards
  Codex notifications directly to any user callback. Affected hosts need a
  reviewed setup re-apply after upgrading.

### Why / context

- The obsolete Claude command used 60 seconds even for PermissionRequest. The
  current Codex notifier could hide a prior selector in its forwarded
  arguments. Both escaped inspection.

### Evidence

- The two synthetic regressions failed on main and passed after the fix. An
  injected post-replacement failure preserved the current permission check
  through rollback.

### Links

- <https://github.com/sympoies/nils-cli/issues/5417>
