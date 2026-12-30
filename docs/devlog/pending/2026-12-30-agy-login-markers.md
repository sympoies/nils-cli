## 2026-12-30 - Align managed Linux agy login selection and protect renewable profiles
<!-- devlog-id: 2026-12-30-agy-login-markers -->

### Result

- Linux managed children use the same file storage as renewal. Interactive
  commands follow the caller and switches converge both markers. Signed-out
  model checks report agy-not-logged-in. Explicit saves preserve renewable
  profiles.

### Why / context

- On agy 1.6.4 and 1.6.5, a clean local process and a forced file-store process
  can open different logins. Staging the parent marker first keeps the inner
  marker as the managed commit point.

### Evidence

- Outbound-blocked synthetic file-open traces for models and ACP on both
  versions, plus failing-before-fix CLI and launch tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5503>
- <https://github.com/sympoies/nils-cli/issues/5226>
