# Test-change admission v1

Designated GitHub review admission checks the PR comparison for test changes.
It runs in `pr review-handoff check` (including `--dry-run`) and the existing
assigned delivery/merge publication gates. Unassigned PRs, GitLab, and the local
provider do not use this designated-review gate.

The check reads PR head, base, author and body, enumerates complete PR-file
metadata, inspects source patches for that comparison, and rereads the PR metadata. It requires complete evidence;
head/base/body drift, malformed or truncated hunks and binary source fail with
`test_changes_incomplete`. Deterministic bounds fail with the non-retryable
`test_changes_limit_exceeded` error; see [limits and recovery](#limits-and-recovery).
Ordinary comparisons discard non-source patches before backend stdout capture;
asset deletions and binaries are represented by file metadata and blob IDs.
Source paths include ordinary application files because they can contain inline
tests. The existing backend limits and redaction apply. No patch source text is included in diagnostics.

## Findings

Each finding names an exact repository-relative file and one of:

| Kind | Signal |
| --- | --- |
| `deleted-test` | Deleted test source file or rename of an old test source path |
| `deleted-test:<name>` | One removed recognizable test signature or Rust test-module declaration. The name includes enclosing scopes where supported |
| `assertion-change` | Removed or edited assertion, including potential weakening |
| `new-skip` | Added skip, ignore or expected-failure marker |
| `import-addition` | A declared new mapped file has no upstream counterpart; inspect its complete ordinary patch |
| `import-adaptation` | A mapped added file differs from its declared upstream blob; review the full adaptation against upstream |

The detector is a conservative diff heuristic, not a proof of logical
implication or a language parser. Assertion strengthening can also be flagged.
New assertions alone are permitted. Moving identical assertions within a file
or changing code whitespace alone does not require a declaration.

Multiline literals preserve raw lines, including whitespace and comment
markers. When both file images are available, the detector also compares
assertions whose opening lines fall outside the diff hunk.

For changed Rust, JavaScript/TypeScript, Python and Java files, the detector
compares test names and enclosing scopes in the complete pre-image at the
three-dot merge base and the complete post-image at the PR head. Declarations
distinguish same-named tests in different scopes. The key joins scope names with
`::`.

| Language | Enclosing scopes | Example finding kind |
| --- | --- | --- |
| Rust | Inline modules and `impl` headers | `deleted-test:outer::Fixture::contract` |
| JavaScript/TypeScript | Statically titled `describe` suites | `deleted-test:describe('group'::test('contract'` |
| Python | Classes | `deleted-test:Suite::test_contract` |
| Java | Classes | `deleted-test:Suite::contract` |

Go tests use their function name. Test and skip markers are recognized in their
own source language outside comments and string literals. Rust detection includes
recognizable named declarations inside macro input and declarations annotated
with `#[rstest]` or `#[test_case(...)]`. Macro expansion and runtime generation
require manual review. Removing `#[cfg(test)] mod tests;` also requires a
declaration, including when the attribute is on the preceding line.

JavaScript scope keys recognize `describe`, `describe.only` and `describe.skip`
with a static title and callback. Parameterized suites, other suite modifiers,
and options-first suite signatures require manual review.

JavaScript case titles can start on a later line and contain escaped quotes.
An `it.each` or `test.each` table has one row keyed by its title, for example
`deleted-test:it.each('adds%i'`. Individual case removals from a surviving
table remain a manual review item.

Skip signals include Rust `#[ignore]`, `#[cfg(any())]`, `#![cfg(any())]`
and `#[cfg_attr(..., ignore)]`, pytest skip/skipif/xfail/importorskip,
unittest skip and `SkipTest`, and the pytest settings that drop tests from
collection (`__test__ = False`, `collect_ignore`, `pytest_ignore_collect` and
`pytest_collection_modifyitems`). They also include JavaScript skip calls,
Go `Skip`, and Java `Ignore`/`Disabled`.
Source extensions include Rust, Python, JavaScript/TypeScript (`.js`, `.jsx`,
`.ts`, `.tsx`, `.cjs`, `.mjs`, `.cts`, `.mts`), Go, Java/Kotlin, shell, Ruby,
C#, and C/C++.

The detector pairs surviving scoped identities before considering moves. A
unique old and new occurrence in the same language needs no removal row when
only the declaration name or enclosing location changes. Comparison keeps
literal values, assertions and execution attributes.

Python comparison follows continued statements and includes parameter rows
on the test and every enclosing class. An unknown decorator or an unresolved
enclosing scope keeps the finding. So do module or class marks and skips that
differ between the two files.

By default, pytest collects tests from files named `test_*.py` or `*_test.py`,
and from `Test*` or unittest classes without a constructor. A unittest class
names `TestCase` or `IsolatedAsyncioTestCase` as a base, alone or after
`unittest.`. Other bases are unknown. A class with an unknown base can be
collected when a test leaves it, and is not assumed to be when a test arrives.
A move to a place that is not known to be collected keeps the finding, unless
the test leaves a class that pytest ignores, or stays in the same file inside
the same class statements.

Rust moves and table targets require a recognized test registration at
crate or inline module level. A conditional compilation guard alone cannot
register a test. Local functions, associated functions, unknown attributes
and unresolved conditions on the crate, module or test cannot prove a move
or a consolidation target. Macro arguments inside parentheses, brackets or
braces cannot establish registration. A test name that survives only inside
a macro still leaves a removal finding.

Incomplete bodies, ambiguous matches and disabled destinations retain their
findings. A whole test file loses its file-level finding only when all its
tests move and no unaccounted assertion remains. Other renames use the old
test source path for the file-level `deleted-test` declaration, including
disabled destinations. A content-changing rename compares each image using
that image's source language.
Custom frameworks and dynamically generated tests can require manual review.
Existing test-first, CI, review ledger, identity and merge gates continue to apply.

## Author declarations and intentional-change allowlist

Before requesting a review, run the read-only preview against the provider head:

```sh
forge-cli pr review-handoff test-changes 123 --expected-head <full-head-sha>
```

To generate a copyable section even when the current declaration is malformed, add
`--emit-declaration`. Text output is a complete Markdown section; JSON output
has `data.declaration`. Each detected row has a `<reason>` placeholder that
must be replaced with a concrete reason before validation. With no findings the
section contains `None.`. This preview is supported for GitHub; the local provider
does not support review-handoff.

It requires no assignment or existing review and writes no provider state. Text
output prints exact file/kind rows and `Test changes confirmed: sha256:<digest> (forge-cli <version>)`.
With `--format json`, `data` contains `number`, `head_sha`, `base_sha`, `findings`
(`path`/`kind` objects), `warnings` (strings), `digest`, `confirmation` and nullable `provenance_import`.
The latter contains the upstream source, mappings, adaptation and addition paths, complete
file count, verified-file count, manifest digest, comparison digest and declaration
digest when the mode below is active. When scoped inspection or patch reconstruction
resolves a merge base, the confirmation digest binds its SHA. Provenance summaries
also expose it as `merge_base`. This is inspection evidence,
not review admission. It uses the same complete comparison, metadata re-read
and digest calculation as admission.

The normal preview also lists each new test function and a nearby surviving
test. In JSON, each `data.new_tests` entry has `path`, scoped `name`, one-based
head `line` and `nearest`. The latter is a location with the same three fields
or `null` if there is no candidate. The search uses only inspected images.
It prefers the same scope in the same file, then the nearest line in the file,
then the shortest directory distance in the same language. Ties use path,
line and scoped key. Matched moves and new rows in an existing table do not
count as new functions. A Rust test counts even when another attribute, such as
`#[cfg(unix)]`, decides where it runs. Suggestions do not affect declarations or
confirmation.

To fill every row with one concrete reason, supply a single line of at least
12 characters in a UTF-8 file. Preview that section and write it at the same
head with these commands.

```sh
forge-cli pr review-handoff test-changes 123 --expected-head "$head" --emit-declaration --reason-file reason.txt
forge-cli pr review-handoff test-changes 123 --expected-head "$head" --write-body --reason-file reason.txt
```

`--write-body` replaces the live section or appends one when absent. Other
level-two sections and fenced examples outside the section remain intact.
A fence closes only on its own character, at least as many times as it opened
and with nothing after it. The write is refused when a line before the
section starts with HTML, or when the section itself holds any. A comment alone
on its line, `<reason>` and the names of current findings are allowed. A stray `Test changes:` line or duplicate heading is refused with
the offending line. Writing findings requires a reason. With no findings, writing `None.`
needs no reason file. The write uses the publication checks and response of
`pr edit`, including dry-run support. Recheck the digest after writing.

For every flagged file/kind, add a row under the level-two `Test changes`
heading in the PR body. Use one `deleted-test:<name>` row per removal or group
specific keys under a verified table. A file-level `deleted-test` row never
covers per-test removals in a file that still exists (retired form; the
`test_changes_undeclared` diagnostic names it).

Rows matching neither a finding nor an optional change are listed as stale
in the same diagnostic. Retired and stale rows are also warnings
when every finding is covered: the preview prints them and lists them in
`warnings`, and admission writes them to standard error; they never fail an
otherwise declared comparison. Give a concrete reason and describe the
retained coverage or replacement owner. The reason must contain at least 12 characters.
Malformed and mismatched declarations report the exact detected rows with placeholders.

```markdown
## Test changes

- tests/test_api.py | assertion-change | The replacement assertion protects the supported response contract.
- tests/test_old.py | deleted-test | The consolidated API test retains the obsolete case's contract.
- src/api.rs | deleted-test:rejects_old_token | The remaining token test retains the obsolete case's contract.
```

### Shell tests and optional declarations

A shell source file is a test when a path component is `test`, `tests` or
`__tests__`, when its name starts with `test_`, when the first or last word
of its name is `test` or `tests`, or when the name contains `.test.` or
`.spec.`. Examples are `scripts/test-api.sh` and `tests/runner.sh`.

| Kind | Shell signal |
| --- | --- |
| `assertion-change` | A removed or edited statement that decides whether the run fails |
| `new-skip` | A new `skip` command or `exit 77` |
| `deleted-test:<name>` | A removed `test_*` function, or a removed or replaced call to one |

A statement decides the result when it contains one of these outside a
substitution:

- a `test`, `[`, `[[` or `((` condition, `if`, `elif`, `&&` or `||`
- `grep`, `egrep`, `fgrep`, `rg`, `cmp`, `diff`, or `jq` with its exit status option
- `exit` or `return` with a status other than `0`, `set -e`, or `die`
- a command whose name starts with `fail`, `expect` or `refute`

A name that contains `assert` counts in every position. The body of a helper
function with such a name is one statement, because a weaker helper weakens
each test that uses it.

A direct call, and each command that receives the name as an argument, count
separately. Changing `test_case` to `note test_case` is therefore a removal.
Arguments of `echo`, `printf`, `type` and variable declarations are text.

Statements end where the shell ends them. Quoted values, here-documents,
backslash continuations and open conditions belong to their statement.
A continuation inside a word joins both parts, as in the shell.
Source that nests more than 31 quotes, substitutions or groups, or that
repeats its embedded text past a size limit, needs rows for an assertion
change and a skip when it changes. So does a test name passed to a command
whose own name is longer than 64 bytes.
Comments and layout do not. Programs passed in a string or a here-document
are inspected in their own language when the command names Python, Node.js
or a shell. Other here-document text counts only when it contains an assertion
call.

A shell test runs only when something calls it. A renamed or moved function
therefore keeps its removal row, and a shell function cannot be a table for
consolidated tests. A plain command that fails only through `set -e`, an early
`exit 0` and test discovery at run time require manual review.

New tests and assertions require no row. Authors can document them with
`test-addition` and describe changes to test helpers or fixtures with
`fixture-change`. A `fixture-change` row is accurate for a file under a
fixture directory, or for a test file whose tests and assertions stay the
same. These optional rows avoid a stale warning only for the named change at
the reviewed head. They never cover a finding or appear in the
required declaration.

### Consolidated tests

A table in the same file uses its scoped key. For a table in another file,
prefix its key with the repository-relative path and `#`.

```markdown
- tests/parser.rs | consolidated-tests:cases | covers `empty`, `missing`; The table checks both input errors.
- tests/other.rs | consolidated-tests:tests/parser.rs#cases | covers `bad`; The existing malformed row checks the same error.
```

Only listed `deleted-test:<key>` findings at the row's source path are covered.
Unmatched keys produce stale warnings. A key containing a backtick requires
its own ordinary row. The reason after the list must have at least 12
characters. File deletions, assertion changes and skips require their own rows.
Preview and check show covered removals under each row. The preview also
returns them as `consolidations` in JSON. Each finding remains visible and
the comparison and declaration still require independent confirmation.

The target must be exactly one enabled test at the reviewed head, including
when there are no findings. The table may be unchanged. Recognized forms are
JavaScript `.each`, Rust `#[case]` or `#[test_case]`, Python `parametrize`, and
loops over literal lists or constant lists in the same file. A missing,
unreadable, ambiguous, disabled or ordinary non-table target fails admission.
So does a Python target that pytest does not collect by default, or one in a
file with a skip outside its functions.

### Committed declarations

For declarations too large for the PR body, commit a UTF-8 file containing the
same declaration rows and reference it in the section:

```markdown
## Test changes

Declaration file: docs/test-change-declarations.txt
```

The path is repository-relative, must be added in this PR, and is read from
the exact reviewed head. An existing file cannot serve as this PR's
declaration: its rows were declared for earlier PRs and would revive to cover
findings this PR did not declare. Body rows and file rows combine. Missing
files, paths outside the repository, and malformed file rows fail admission.
The confirmation digest includes the file contents, so rerun the preview and
obtain a new confirmation after a change.

The per-PR allowlist uses the same exact file/kind format with `allow`
before the path. Use it for intentional removals, quarantines, or false positives:

```markdown
## Test changes

- allow tests/test_old.py | deleted-test | Intentional removal; tests/test_api.py retains the response contract.
```

There is no file/kind pair or declaration row count cap. Globs and repository-wide
exemptions are not accepted.
An empty section or a standalone `None.` as its only nonblank line declares no
findings; neither covers an actual finding. Otherwise, nonblank declarations
must use the list form `- path | kind | reason` or the declaration file reference; preview and check reject
malformed or mixed declarations before review ledger admission.
Rows inside fenced examples do not count. An allowlisted finding still requires
reviewer confirmation. Missing declarations fail with `test_changes_undeclared`.
No command-line override bypasses this requirement.

Rerun the preview after editing declarations. Give its updated confirmation line
to the designated reviewer, who independently inspects the changes and includes
the line in the first passing review when satisfied.

## Provenance imports

A complete large initial import may declare immutable upstream provenance in
one PR-body section. This mode applies only to mapped **added** files; existing
modified, removed and renamed files always retain normal test-change inspection.
The upstream repository must be on the selected GitHub host. Its reads resolve
through the normal identity policy under that repository's own `api_read` scope,
then restore the PR command scope. The principal must be authorized to read the
upstream repository; PR authorization alone grants no upstream access.

````markdown
## Provenance import

```json
{
  "repository": "example/upstream-library",
  "commit": "0123456789abcdef0123456789abcdef01234567",
  "mappings": [{"destination": "vendor/library/", "source": "packages/library/"}],
  "adaptations": ["vendor/library/tests/api.test.ts"],
  "additions": ["vendor/library/NOTICE.txt"]
}
```
````

Use a full 40-character commit SHA. Directory prefixes end in `/`; an empty
`source` maps from the upstream root. Destination prefixes cannot overlap.
Paths must be normalized relative printable ASCII without whitespace, control,
quote, pipe or backslash bytes. Adaptations are exact destination paths, without
globs. Optional `additions` lists exact genuinely new paths under a mapping
that have no upstream counterpart, such as added license notices. These paths
must be distinct from adaptations. Duplicate sections, unknown JSON fields,
invalid mappings, duplicate paths and stale adaptation/addition entries are
refusals. A heading inside a fenced example does not activate the mode. Remove the section to use ordinary comparison admission.

The tool enumerates PR files in 100-file pages and requires each page's size
and unique paths to agree with the PR's `changed_files`. It reads the pinned
upstream commit and its complete recursive tree, checking object identities and
refusing `truncated` trees. Equal full Git blob IDs prove identical blob bytes;
no checkout, user-provided manifest or downloaded patch excerpt substitutes for
these provider reads. Only these verified additions may omit their inline patch.
Missing upstream blobs outside declared `additions`, unsupported upstream object
types and undeclared byte mismatches fail closed. Declared additions and unmapped
files remain in ordinary inspection; additions are never counted as verified
identical files. Every declared addition produces `import-addition` and needs a
`## Test changes` row and the same independent confirmation as other findings.

Verified additions are represented by a SHA-256 digest of sorted JSON tuples
`[destination_path, upstream_path, blob_sha]`. The confirmation digest binds that
manifest, complete provider file records, upstream source/mappings, full PR body,
and exact provider base/head. Text preview prints the verified count and manifest
digest; JSON exposes the same summary. The independent review report must include
the exact `Test changes confirmed: sha256:<digest> (forge-cli <version>)` line even when every file is
identical and findings are empty. The existing designated publication and ledger
gates bind the report to the assignment and exact head; there is no alternate
approval route.

Every declared byte adaptation produces `import-adaptation`, including changes
without recognizable test syntax. Give it a concrete `## Test changes` reason
and retained-coverage explanation, alongside any ordinary findings. The reviewer
must compare the adaptation with upstream: an added-file patch alone cannot
reveal assertions removed from the upstream version. Residual patches must be
readable and complete; both hunk lengths and total additions/deletions are checked.
Omitted whole hunks are refusals.

When a residual provider patch is absent, the
tool resolves the three-dot merge base from the immutable base/head comparison,
reads file metadata at that merge base and the exact head, and fetches the named
Git blobs, and verifies their sizes and full Git SHA-1 identities after Base64
decoding. Added/removed files use an empty missing side; renames read the old
path at the merge base and the new path at head. Complete UTF-8 text without NUL bytes is
compared locally with Git, with a 15-second process deadline and bounded output,
then inspected by the same detector. No local checkout content or mutable branch
ref is used. The existing backend response ceiling still applies to every blob
response. See the provider's [blob contract](https://docs.github.com/en/rest/git/blobs#get-a-blob).

A binary residual without a provider patch uses `test_changes_incomplete` with
`details.cause.code=residual_binary_patch_unavailable`, the exact path,
`retryable=false` and `next_action=correct_provenance_declaration`.
Keep upstream-identical binary additions mapped; binary patch omissions cannot
be declared away. The residual comparison retains the ordinary 4 MiB /
fewer-than-300-files bounds, including locally reconstructed patches.

The complete import must contain fewer than 3,000 changed paths (the provider
PR-files ceiling is not accepted as proof of completeness). Each provider response
also retains the backend's 8 MiB capture ceiling. The complete upstream recursive
tree must fit GitHub's tree limits (100,000 entries / 7 MB); splitting only the
downstream PR does not shrink that tree. Use ordinary smaller comparisons when
the import cannot satisfy these requirements; no partial-list or environment
bypass exists. See the provider's [PR-files](https://docs.github.com/en/rest/pulls/pulls#list-pull-requests-files)
and [tree](https://docs.github.com/en/rest/git/trees#get-a-tree) contracts.

Provenance refusals use exit 65 and typed recovery hints:
`provenance_import_invalid` and `provenance_import_mismatch` require
`correct_provenance_declaration`; `provenance_import_incomplete` requires
`retry_complete_upstream`. Backend failures preserve their typed cause and recovery
metadata, including identity-policy and provider refusals. Incomplete PR pages/patches remain
`test_changes_incomplete`. Re-run preview after correcting the source, mappings,
adaptations or declarations; stale confirmations cannot admit a changed import.

## Limits and recovery

Deterministic bounds never become retryable just because provider evidence is
fetched again. They use exit 65, `test_changes_limit_exceeded`,
`details.retryable=false` and `details.next_action=split_comparison_or_rename_paths`.
The diagnostic names the bound and recovery; oversized ordinary source patches
also name the affected paths. There is no silent bypass.

| Limit name | Accepted comparison | Recovery |
| --- | --- | --- |
| `file_count` | Fewer than 300 source paths in ordinary inspection; fewer than 300 residual files for provenance imports | Split the PR into smaller comparisons |
| `diff_bytes` | At most 4 MiB (4,194,304 UTF-8 bytes) of ordinary source patches or provenance residual patches | Split the PR into smaller comparisons |
| `path_bytes` | Unquoted printable ASCII paths without whitespace, control, quote or pipe bytes | Rename affected paths to supported names, splitting the PR if needed |

Complete PR-file enumeration enforces `provider_file_count` below 3,000 in both
modes. Ordinary inspection reads 100-file metadata pages with patches removed,
then rereads each 100-file page that holds a path with a supported source
extension (old or new) once, keeping bounded patches only for those paths. A
patch page whose response exceeds the backend ceiling is `diff_bytes` and names
the page's source paths. Missing source patches are reconstructed from
verified immutable blobs using the same procedure as residual provenance patches.

`pr review-handoff check` runs this comparison once: when it validates the
declaration before the review gate, admission reuses that comparison after a
fresh subject read confirms the PR head, base and body are unchanged; a change
is `test_changes_incomplete`. Provider calls are bounded per run by the
[provider call budget](forge-review-state-v1.md#provider-call-budget).

Inspection reads verified UTF-8 blobs at the merge base and head for scoped
source files, Go test files (`*_test.go`) and shell test files, including
renames without hunks. For a whole-file addition or removal, the
reconstructed bytes must match the provider blob ID, including line endings. A mismatch refuses the comparison.
When a patch is omitted, the comparison keeps the exact verified blob bytes.
A rename to an unsupported extension retains the original test identities
and the file-level deletion finding. The backend response ceiling applies
to these image reads. The comparison retains
each scoped key, occurrence, source location and original text internally.
Image reads alone do not add digest inputs.

The images of up to 25 files arrive in one GraphQL read of the two commits' tree
entries. An image is used only when it is a regular-file blob, is neither
truncated nor binary, its text hashes to the entry's git blob sha, and the head
entry is the blob the PR file list names. Any other image, and every image of a
failed batch, is read per file through the contents and blob endpoints with
their own checks.

File metadata is rechecked before accepting each patch; the confirmation binds
all enumerated file metadata, inspected patches and any resolved merge base.
Unrelated assets consume neither the 4 MiB patch budget nor the 300-source-path
budget. With a provenance declaration, `file_count` and `diff_bytes` still apply
to the residual preview. A large
initial import can use [verified provenance](#provenance-imports) instead of
splitting identical upstream additions solely to fit the preview.

Both Git-quoted headers (including escaped non-ASCII paths) and unsupported
`---`/`+++` or rename paths use `path_bytes`. A retry cannot clear these bounds;
use supported names before the comparison base and rerun the preview. Renaming
within a PR still exposes the old path; if the base already contains unsupported
names, request an explicit maintainer recovery rather than retrying or bypassing
admission. Splitting alone cannot repair unsupported base paths. Missing or
truncated evidence remains `test_changes_incomplete` with `retryable=true`.

## Reviewer confirmation

After inspecting the declared and allowlisted changes, the designated reviewer
includes the diagnostic's exact line in their published passing review report:

```text
Test changes confirmed: sha256:<digest> (forge-cli <version>)
```

The line may also appear as a Markdown list item: one leading `-` or `*`
marker, each followed by a space, and surrounding whitespace are stripped
before matching. The `Test-only evidence reproduced` line below is treated
the same way. Nothing else may share the line: text before or after the
confirmation does not match, so the confirmation must stand on its own line.

The digest binds the immutable head/base comparison and the declaration section.
A changed head, base, diff or declaration invalidates confirmation. The ordinary
handoff gate selects and authenticates the review report first; a PR-body claim,
mailbox message, stale review, superseded report or another review author's
confirmation does not count. A PR author cannot confirm their own test changes.

The recorded forge-cli version selects a detector version through a built-in
release table (`test_integrity/detector_version.rs`). A confirmation is valid
while its release maps to the running detector version, so a forge-cli release
that does not change test-change detection keeps published confirmations valid.
The detector version changes only when the same head, base and declaration would
produce different findings, finding keys, declaration parsing or digest input;
review enforces that bump (raise the current version and append a table entry
for the next release in the same change). Only canonical `major.minor.patch`
releases no newer than the running binary map to a detector version; a
prerelease or build suffix, a leading zero or a newer release is unknown, and the
running version always maps to the current detector version.

A confirmation from a release with a different (or unknown) detector version
fails with `test_changes_version_mismatch`; re-preview with the current version
and publish a new confirmation. Emitted lines are unchanged. A binary whose
detector version differs from the confirmation's rejects it; one that shares it
accepts it.

A missing or stale confirmation fails with
`test_changes_unconfirmed` and the
exact line the reviewer must publish, restating that the confirmation must
stand on its own line. When a report line carries the current confirmation
digest inside other text, the refusal also names the near miss and its line
number. A carried source review across a base
sync must also satisfy the current comparison's confirmation.

When the PR declares [test-only evidence](forge-cli-spec-v1.md#test_first--test-first-evidence-gate),
the designated reviewer independently reproduces the three runs, then includes
the preview's `Test-only evidence reproduced: sha256:<digest>` line. The digest
also binds the evidence section. The handoff requires both confirmation lines.

Errors use exit 65 and typed `details.next_action` values:
`declare_test_changes`, `request_reviewer_confirmation`, `repreview_test_changes`, and
`retry_complete_comparison`, plus the deterministic recovery above. Only incomplete comparison evidence is marked
retryable. Readiness checks remain read-only; they never add declarations or
publish confirmation automatically.
