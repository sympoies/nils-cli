## 2026-12-27 - macos-agent refuses see captures that would land on the Desktop
<!-- devlog-id: 2026-12-27-issue-5016-see-desktop-write -->

### Result

- macos-agent exec now refuses a Peekaboo see capture before it starts when the
  omitted output path would make Peekaboo save to its default directory, the
  user's Desktop. The error is a policy refusal (exit 78) with a --path hint,
  for local and SSH execution.

### Why / context

- Peekaboo 4.9.6 saves pixel-only captures (--no-elements, --region, --mode
  area or multi) and image captures without --json to ~/Desktop, and the JSON
  result can report null paths. Refusal keeps argv untranslated; injecting a
  path would need a target-side allocation and a new artifact contract.

### Evidence

- The integration test
  see_without_an_output_path_is_refused_before_it_can_write_to_the_desktop
  failed first with one file on the fixture Desktop. It covers window and app
  captures over local and fake SSH execution. A live macOS check is still
  pending.

### Links

- <https://github.com/sympoies/nils-cli/issues/5016>
