# Verification checks

`pnpm verify` is the single verification entry. It runs every check registered
in `checks/registry.json` in order, stops at the first failure unless told
otherwise, and prints one result per executed check plus a summary. CI runs the
same command, so a local pass and a CI pass mean the same thing.

```bash
pnpm verify          # every registered check
pnpm verify:fast     # fast tier only, for the inner loop
pnpm verify:diff     # every check with the changed-file set from HEAD
```

The entry is `scripts/verify.js`. It has no external dependencies. The project
root is the parent of the directory that contains the executed script, so the
runner always resolves `checks/registry.json` relative to the repository it is
running in.

## Registry schema

`checks/registry.json` is a JSON object with one `checks` array. Each entry is
either a command check or a rule check.

| Field | Required | Meaning |
| --- | --- | --- |
| `id` | yes | Unique, stable check identifier. Appears in every output line. |
| `kind` | yes | `command` spawns an argv array; `rule` imports a JavaScript module. |
| `tier` | yes | `fast` runs on every commit; `full` runs in `pnpm verify` and CI. |
| `command` | command kind | Non-empty argv array. The runner spawns it without a shell. |
| `module` | rule kind | Repo-relative path to an ESM module exporting a runnable function. |
| `covers` | yes | Failure class the check is responsible for. |
| `blind` | yes | Failure class the check explicitly does not cover. |
| `owner` | yes | Team or layer from `checks/required.json` `allowed_owners`. |
| `invariant` | yes | Condition that must hold when the check passes. |
| `review_by` | yes | `YYYY-MM-DD` date, neither in the past nor more than 365 days ahead. |
| `diff` | no | When `true`, the check receives `BRAID_VERIFY_CHANGED_FILES`. |
| `max_blind_spots` | no | Non-negative integer cap on rule `blindSpots`; exceeding it fails the check. |
| `frozen_until` | no | `YYYY-MM-DD` date, at most 30 days ahead, until which the check reports `frozen` and is not run. |
| `freeze_reason` | when frozen | Non-empty explanation required whenever `frozen_until` is set. |
| `freeze_owner` | when frozen | Owner from `allowed_owners` accountable for removing the freeze. |

Fast-tier entries are registered before full-tier entries, so a fast failure
never starts a slow check. A build check is registered before the strict
architecture check that requires the built bundle.

Command checks state the exact argv; no shell interpolation happens. A rule
module is imported and called with `{ root, changedFiles }`. `root` is the
absolute project root of the running repository. `changedFiles` is `null` when
no diff scope was requested, meaning the rule must inspect the whole repository,
and otherwise the array of repo-relative changed paths from `--diff` or
`--diff-base`, which may be empty. An empty array means diff mode with nothing
changed and yields zero findings; `null` must never be coerced to an empty
array, because that would hide whole-repository violations. A rule returns
`true` or `{ ok: true }` to pass, and `{ ok: false, findings: [...] }` to fail.
A rule that throws is a failure, never a pass.

A rule may also return a `blindSpots` array describing statically unresolvable
constructs it encountered. The runner surfaces non-zero counts in text mode as
`WARN   <id>: <n> blind spot(s)` and records `blindSpots` per check in `--json`
output. When `max_blind_spots` is declared on a rule entry, exceeding that cap
fails the check and prints the blind-spot diagnostics alongside any findings.

## Tiers

- `fast` — formatting, lint, types, registry/suite/unit-test self-checks,
  documentation surface check, commit-subject language, note-pair consistency,
  native IPC contract rule, Escape-dismissal ownership, single-implementation
  ownership, host-descriptor fixture ownership, suppression budget governance
  and static test inventory checks. It stays cheap enough for a pre-commit hook and the inner
  loop.
- `full` — fast tier plus Rust and frontend tests, Clippy, the production
  build, protocol drift, strict architecture boundaries and live test inventory
  counts.

`--fast` filters by tier and preserves registry order.

## Flags

| Flag | Effect |
| --- | --- |
| `--fast` | Run only fast-tier checks. |
| `--only <ids>` | Run only the comma-separated check identifiers. Unknown ids exit 2. |
| `--diff` | Compute the changed-file set and pass it to diff-scoped checks. |
| `--diff-base <ref>` | Use `<ref>` instead of `HEAD` as the diff base; implies `--diff`. |
| `--json` | Print one JSON object on stdout and keep diagnostics off stdout. |
| `--keep-going` | Run every selected check even after a failure. |
| `--tail <lines>` | Maximum lines of captured output printed in each failure block. Default `80`. |
| `--list` | Print every registered id, tier, kind and frozen state, then exit 0. |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Every executed check passed. Frozen checks count as not executed. |
| `1` | At least one check failed, including a missing executable, a rule that threw or a blind-spot budget overrun. |
| `2` | Invalid invocation, invalid registry or an unavailable diff input such as missing `git`. |

A missing tool is a failed check, never a skip and never a pass. A rule that
throws is exit `1`, never `0`.

## Output

Normal mode prints `PASS`, `FAIL` or `FROZEN` per check, a `WARN` line whenever
a rule reports blind spots, then a summary. A failure prints the check id, the
exact command, a bounded tail of that command's combined output, and the
summary. Output is never unbounded.

`--json` prints exactly one JSON object on stdout:

```json
{
  "ok": true,
  "checks": [
    {
      "id": "rust-fmt",
      "status": "passed",
      "durationMs": 412,
      "exitCode": 0,
      "blindSpots": 0
    }
  ]
}
```

`status` is `passed`, `failed` or `frozen`. `exitCode` is the spawned process
exit code for a command check and `0` or `1` for a rule check; it is `null` only
for a frozen check, a missing executable and a rule module that cannot be called.
`blindSpots` is the integer blind-spot count reported by the check (`0` for
commands and frozen entries). Everything that is not the report goes to stderr.

## Diff scope and environment

With `--diff`, the changed-file set is the union of:

- `git diff --name-only HEAD`, or `git diff --name-only <ref>` with
  `--diff-base`;
- `git ls-files --others --exclude-standard`, so untracked files are included.

Paths are repo-relative, deduplicated and sorted, with `core.quotepath=false`
so non-ASCII filenames are never octal-escaped. A git failure or a missing git
executable exits 2. An empty set is valid: diff-scoped checks receive an empty
array and produce zero findings, while a whole-repository run passes
`changedFiles: null` to rules and never the empty array.

Entries with `"diff": true` receive the set in `BRAID_VERIFY_CHANGED_FILES` as
newline-separated paths with no trailing newline. Other checks do not receive
the variable. A check must be marked `diff` before it may rely on it.

## Freeze semantics

`frozen_until` compares against the current UTC date as `YYYY-MM-DD`.
`frozen_until` equal to today still skips the check; the previous day no longer
does. A frozen check is reported, contributes status `frozen` in JSON, and its
command is never spawned and its rule module is never imported. Freezing is a
bounded escape hatch for a known-broken check, not a pass: `frozen_until` may
be set at most 30 days ahead, must be accompanied by `freeze_reason` and a
valid `freeze_owner`, and an expired freeze fails the metadata gate.

## Metadata and wiring validation

`node scripts/check-registry.js [--today YYYY-MM-DD]` validates
`checks/registry.json`, `checks/required.json`, the fixture directories under
`checks/fixtures/`, the unit test files under `checks/tests/`, `package.json`,
`.githooks/pre-commit`, `.githooks/commit-msg`, `.github/workflows/ci.yml` and
`.github/workflows/verify-canary.yml` without running any check. `--today`
supplies the UTC comparison date and defaults to the current UTC date.

`checks/required.json` pins the baseline gate contract:

- `allowed_owners` — canonical owner vocabulary (`backend`, `frontend`,
  `documentation`).
- `required_unit_tests` — required `*.test.js` files under `checks/tests/`.
- `required_checks` — required check identities (`id`, `kind`, `tier`, and the
  exact `command` array or `module` path) that cannot be silently deleted,
  demoted or swapped for no-ops.

`check-registry.js` rejects:

- a missing required metadata field, an unknown `owner`, a malformed command or
  module, a duplicate check identifier or an invalid `max_blind_spots`;
- a `review_by` date that is invalid, already past or more than 365 days ahead;
- a `frozen_until` date that is invalid, already past or more than 30 days
  ahead, or a freeze missing `freeze_reason` or an allowed `freeze_owner`;
- any missing required check or any mismatch in its `kind`, `tier`, `command`
  or `module` against `checks/required.json`, or any missing file in
  `required_unit_tests`;
- a command or rule module that re-enters `scripts/verify.js` or `pnpm verify`;
- a fixture directory with no registered check, and a rule check with no
  fixture directory;
- `package.json` scripts drifting from the canonical `verify`, `verify:fast`,
  `verify:diff` and `hooks:install` definitions;
- `.githooks/pre-commit` missing an active (non-comment) `pnpm verify:fast`
  invocation or lacking executable permissions, and `.githooks/commit-msg`
  missing an active `scripts/check-commit-messages.js` invocation or lacking
  executable permissions;
- `.github/workflows/ci.yml` missing `push`, `pull_request` or `merge_group`
  triggers, using `actions/checkout` without `fetch-depth: 0`, missing
  `clippy`/`rustfmt` in `dtolnay/rust-toolchain`, referencing
  local composite actions or local reusable workflows, containing anything other
  than one `run: pnpm verify` step, setting `continue-on-error`, `if`, `shell`
  or `working-directory` on the gate job or step, running any other direct
  gate command, or omitting a step before the gate whose active `run` text
  removes a known preinstalled runner SDK path with `rm -rf` and reports
  `df -h`;
- `.github/workflows/verify-canary.yml` missing required triggers, depending on
  `pnpm verify` or `scripts/verify.js`, bypassing via `continue-on-error`/`if`/
  local actions, or omitting direct execution of `cargo test`, `biome`,
  `check-registry.js`, `check-suite.js` and `node --test`.

Every problem prints one line naming the check id (or `registry` / `required`)
and the field. Exit `0` is clean, `1` reports at least one metadata or wiring
problem and `2` marks an invalid invocation.

## Fixture self-tests

`node scripts/check-suite.js` exercises the checks themselves. A fixture case
file lives at `checks/fixtures/<check-id>/cases.json`:

```json
{
  "cases": [
    {
      "name": "disallowed dependency fails",
      "files": { "crates/braid-protocol/Cargo.toml": "...content..." },
      "argv": ["bash", "{{root}}/scripts/verify-arch-boundaries.sh", "--root", "{{case}}"],
      "expect": { "exit": 1 }
    }
  ]
}
```

`files` maps a relative path to full content and is materialized in a fresh
temporary directory per case. A command check runs `argv`, or its registered
`command` when `argv` is absent, with the case directory as the working
directory and `{{root}}` (project root) and `{{case}}` (case directory)
expanded in every argument. A rule check is imported from the project root and
called with `{ root: caseDirectory, changedFiles: changed ?? null }`; its
findings are collected from `findings[].code`, and a bare string finding is
accepted.

A case passes only when every declared expectation matches exactly. `expect.exit`
compares the exit code; `expect.findings` compares the finding-code multiset
after sorting both lists, so a duplicated code must be declared as often as it
is produced. A mismatch fails the run with a line naming
`<check id> / <case name>`.

Every active rule check needs at least one case with a non-empty expected
finding list and one case with an empty list; otherwise the suite fails naming
the check. A frozen check is reported `FROZEN` and its cases are not run. A
malformed `cases.json` or an unknown fixture directory also fails with a clear
line.

`protocol-drift` carries a fixture under `checks/fixtures/protocol-drift/cases.json`
that invokes `bash scripts/verify-protocol-ts.sh --check-dir <dir>` to verify
both a matching generated directory and a tampered `domain.d.ts`.

## Incident corpus

`checks/incidents/<date>-<slug>/case.json` records an escaped defect and the
check that must catch it:

```json
{
  "name": "unregistered native IPC command",
  "check": "tauri-command-registry",
  "files": { "src/features/example/view.tsx": "invoke(\"missing_command\");\n" },
  "changed": ["src/features/example/view.tsx"],
  "expect": { "findings": ["missing-command"] }
}
```

An incident may target either a rule check (`expect.findings`) or a command
check (`expect.exit`, which must be a non-zero integer), or both. The suite
materializes the files, runs the target check the same way as a fixture case
and verifies every declared expectation. A frozen target check is reported as
frozen and does not fail the suite. See `checks/incidents/README.md` for the
full format and policy.

The suite exits `0` when every executed case, rule direction and incident
matches and `1` on any mismatch, malformed input or unknown check; it always
prints a final summary.

## Native IPC command registry rule

`tauri-command-registry` is a diff-scoped rule over the desktop shell's native
IPC surface with `max_blind_spots: 0`. It strips Rust comments and string
literals before collecting `#[tauri::command]` functions from
`src-tauri/src/**/*.rs` and `tauri::generate_handler![...]` entries from
`src-tauri/src/lib.rs`, scans `src/**/*.ts`, `src/**/*.tsx`, `src/**/*.js` and
`src/**/*.jsx` for literal `invoke("name")`, `invoke<T>("name")` and
`__TAURI_INTERNALS__.invoke("name")` call sites, and reports:

| Code | Meaning |
| --- | --- |
| `missing-command` | A literal `invoke` name has no `#[tauri::command]` function. One finding per call site. |
| `unregistered-command` | A command function is absent from `tauri::generate_handler!`. |
| `orphan-registration` | A handler entry has no command function. |

In diff mode (`changedFiles` is an array), findings are filtered to changed
files plus cross-file `unregistered-command` findings for commands invoked from
a changed frontend file, so adding a call to an unregistered Rust command is
caught even when `src-tauri/` was untouched. An empty `changedFiles` array
yields zero findings.

Dynamic first arguments (variables, expressions or non-static templates) and
indirect `invoke` alias bindings (`const run = invoke`, `import { invoke as fn }`,
`const run = window.__TAURI_INTERNALS__.invoke`) are reported as `blindSpots`.
Because `tauri-command-registry` sets `max_blind_spots: 0`, any unresolvable
call or alias fails the check instead of silently bypassing it. Commands
generated by macros or `const fn` items remain declared blind spots of the
lexical scanner.

Its fixture is `checks/fixtures/tauri-command-registry/cases.json` and the
recorded escaped defect is
`checks/incidents/2026-11-26-native-ipc-registration/case.json`.

## Commit-message rule

`commit-message` (`scripts/check-commit-messages.js`) enforces the Chinese
commit-subject rule. `subjectOf` ignores blank lines, `#` comments and the
scissors section of `COMMIT_EDITMSG`; `evaluateSubjects` reports
`non-chinese-subject` when the first real subject line has no Chinese
character. The Conventional Commits prefix stays English, so only the presence
of Chinese text is required.

The check runs in two places. `.githooks/commit-msg` calls
`--file "$1"` for the message Git is about to create, including a local merge
commit. The registered fast check calls no argument and validates the current
CI range: `pull_request` and `merge_group` use the event base and head SHAs,
`push` uses `before..after`, and a local run validates `HEAD^!`. Merge commits
(and therefore host-generated merge subjects) are skipped in range mode
because they have more than one parent. `ci.yml` checks out with
`fetch-depth: 0` so the range objects exist; `check-registry.js` enforces that
checkout setting. A shallow range prints a visible skipped line instead of a
false pass. The hook is opt-in and `--no-verify` bypasses it.

Its fixture is `checks/fixtures/commit-message/cases.json` and the recorded
escaped defect is
`checks/incidents/2026-12-09-english-commit-subject/case.json`.

## Agent-note pairing rule

`notes-pairing` (`scripts/check-notes.js`) audits every note under
`.ai-workflow/notes/{lifecycle}/{class}/`. Each English `*.md` body needs its
`*.zh.md` sibling and `*.i18n.yaml` consistency record; each record must name
exactly those two bodies and store their SHA-1 git blob hashes. Editing either
body without re-recording the pair leaves the hash stale and fails
`out-of-sync-note-pair`. The check also reports `missing-note-translation`,
`missing-consistency-record`, `invalid-consistency-record` and
`orphan-note-side`. It does not prove both languages say the same thing;
`ai-workflow notes validate` and review own that judgment.

Its fixture is `checks/fixtures/notes-pairing/cases.json` and the recorded
escaped defect is
`checks/incidents/2026-12-09-stale-note-pair-hashes/case.json`.

## Escape dismissal rule

`escape-dismissal` (`checks/rules/escape-dismissal.js`) keeps Escape dismissal
in one owner. A non-modal surface registers with `useEscapeDismiss` from
`src/components/ui/escape-layer.ts`; the shared layer dismisses only the
topmost registered surface and yields to a modal or menu that handled the same
key and called `preventDefault`. A surface that instead installs its own global
`keydown` listener and handles `Escape` inside it makes precedence depend on
listener registration order, so adding a surface can silently make one Escape
dismiss two of them.

The rule scans product TypeScript under `src` (test files and the shared module
excluded) for `addEventListener("keydown", ...)` and resolves the handler body;
a handler that mentions `Escape` reports `raw-escape-listener` with the path,
line and the fix. A handler body the scanner cannot resolve is a blind spot, and
`max_blind_spots: 0` fails closed. It runs whole-repository, so a listener
cannot hide behind a narrow diff.

Its fixture is `checks/fixtures/escape-dismissal/cases.json` and the recorded
escaped defect is
`checks/incidents/2026-12-09-raw-escape-listener/case.json`.

## Duplicate implementation rule

`duplicate-implementations` (`checks/rules/duplicate-implementations.js`) keeps
one implementation per concept. It extracts Rust `fn` bodies and TypeScript
`function` and arrow-function bodies from product source, blanks comments and
string contents for brace matching, normalizes whitespace, and groups bodies of
at least 180 characters. A body that appears verbatim in two different files is
one finding; the message names both `path:line` locations and says to keep one
implementation in the module that owns the concept and import it instead.

Test helpers, `#[cfg(test)]` modules, generated declarations and the provider
adapters are out of scope. The adapters keep parallel private per-provider
session tables by design, so one provider's lifecycle cannot constrain another.
The rule runs whole-repository, so a duplicate cannot hide in an unchanged file
beside a changed copy.

Its fixture is `checks/fixtures/duplicate-implementations/cases.json` and the
recorded escaped defect is
`checks/incidents/2026-12-09-duplicated-download-headers/case.json`.

## Host descriptor fixture rule

`inline-host-descriptor` (`checks/rules/inline-host-descriptor.js`) keeps host
capability defaults in one typed place. A full `HostCapabilities` literal in a
root Vitest file has to be edited again whenever the protocol adds a capability
field; the previous `supports_issue_sync` addition had to patch several
fixtures. `src/__tests__/host-fixtures.ts` exports `makeHostDescriptor` and a
`defaultHostCapabilities` object with a `satisfies HostDescriptor["capabilities"]`
clause, so a new protocol field becomes one compile error in one file.

The rule scans `src/__tests__` for a `supports_sdk_bridge:` literal, which marks
a full host capability block, and allows only the shared fixture module. Tests
may still override individual capabilities by passing `capabilities` to
`makeHostDescriptor`, or mutate one field on the returned descriptor.

Its fixture is `checks/fixtures/inline-host-descriptor/cases.json` and the
recorded escaped defect is
`checks/incidents/2026-12-09-inline-host-descriptor-drift/case.json`.

## Suppression governance rule
`suppressions` (`checks/rules/suppressions.js`) audits lint suppressions,
typechecker ignores, skipped or ignored tests and `biome.json` exclusion globs
against the budgeted allowlist in `checks/suppressions.json`. It always runs
across the whole repository (`diff: false`, `max_blind_spots: 0`) so expired
budgets or newly added suppressions cannot hide behind a narrow diff.

It scans `crates`, `src-tauri/src`, `src-tauri/tests`, `src`, `packages`,
`scripts` and `checks/rules` (excluding `checks/fixtures`, `checks/incidents`
and `checks/tests` which store test literals) for:

- `rust-allow` (`#[allow(...)]` / `#![allow(...)]`) and `rust-ignore` (`#[ignore]`);
- `biome-ignore`, `ts-ignore` and `ts-expect-error` comments;
- `js-skip` and `js-todo` test modifiers (`test.skip`, `it.skip`, `describe.skip`,
  `test.todo`, `it.todo`, `describe.todo`);
- `biome.json` `files.includes` negation globs against `biome_excludes`.

Every entry in `checks/suppressions.json` declares `path`, `kind`, `max_count`,
`owner`, `reason` and `expires_on`. Unlisted suppressions, count overruns,
expired entries and unapproved `biome.json` exclusions all fail the check.

## Test inventory baseline guard

`scripts/check-test-inventory.js` enforces the minimums and ceilings declared
in `checks/test-manifest.json` so tests, fixtures and incidents cannot be
silently deleted or converted into ignored/pending stubs:

- `test-inventory-fast` (`--fast`, fast tier) verifies that every file in
  `check_unit_test_files` exists under `checks/tests/`, each fixture directory
  meets its `min_cases` floor, and `checks/incidents/` meets `min_incidents`.
- `test-inventory` (full tier) runs the static checks above and additionally
  queries live `cargo test -- --list` (workspace and `src-tauri`) and Vitest
  JSON reports (root workbench and `@braid/client-runtime`) against `min_total`,
  `max_ignored` and `max_pending`.

## Documentation surface check

`node scripts/check-docs.js` reads four durable documents from the project root
and asserts the required needles:

| Document | Needles |
| --- | --- |
| `MEMORY.md` | `pnpm verify`, `pnpm verify:fast` |
| `README.md` | `pnpm verify`, `pnpm verify:fast` |
| `README.zh.md` | `pnpm verify`, `pnpm verify:fast` |
| `.ai-workflow/notes/implemented/architecture/2026-11-25-braid-v2-core-architecture.md` | `pnpm verify`, `2026-11-26-deterministic-verification-layer.md` |

An occurrence of `pnpm verify` immediately followed by `:` does not count, so
the longer `pnpm verify:fast` and `pnpm verify:diff` spellings never satisfy the
full entry. Each missing needle prints one
`check-docs: <document> is missing "<needle>"` line in document then needle
order and the command exits `1`; an unreadable required document is also a
failure naming that document. Otherwise it prints a summary and exits `0`. The
exported `checkDocumentationSurface(documents)` applies the same rules to
supplied text, so the unit tests never depend on the real files.

The same command also rejects a prose copy of a test floor in `MEMORY.md`
(`at least <n> listed Rust workspace`, `<n> root Vitest tests` or `<n>
client-runtime tests`). Floors live only in `checks/test-manifest.json`, so
`findDuplicatedBaselines(memoryText)` makes the stale-number class fail instead
of needing a later calibration commit.

`MEMORY.md` also links the on-demand detail documents under `docs/`. Each
backticked `docs/*.md` path it names must exist, so renaming or deleting one
fails with `check-docs: MEMORY.md links a missing "<document>"` instead of
leaving the map pointing at nothing. `findLinkedDocs(memoryText)` and
`findBrokenDocLinks(memoryText, exists)` expose the same rule to the unit
tests.

## Architecture and protocol check roots

- `bash scripts/verify-arch-boundaries.sh [--strict-final] [--root <dir>]`
  validates the repository by default. `--root <dir>` validates the given
  directory instead, which lets a fixture exercise the real script against a
  synthetic tree; it is mutually exclusive with `--strict-final`. An unknown
  argument or a missing `--root` value exits `2`.
- `bash scripts/verify-protocol-ts.sh [--check-dir <dir>]` runs `export-ts --check`
  and, when `--check-dir` (or `--fixture-dir`) is given, compares the six
  generated binding files against that directory instead of running the
  workspace typecheck.

## Layout

```text
.github/
  CODEOWNERS                 review ownership over gate, rules, hooks and toolchain files
  workflows/ci.yml           authoritative pnpm verify workflow after a runner disk cleanup
  workflows/verify-canary.yml independent canary bypassing scripts/verify.js
.githooks/
  pre-commit                 opt-in hook invoking pnpm verify:fast
  commit-msg                 opt-in hook invoking check-commit-messages.js --file
checks/
  registry.json              registered checks and their metadata
  required.json              locked required check identities, owners and unit tests
  suppressions.json          budgeted allowlist for lint/test suppressions and Biome excludes
  test-manifest.json         minimum test, fixture and incident counts plus ignored/pending caps
  README.md                  this document
  tests/                     Node unit and behavior tests for runner, rules and guards
  fixtures/<check-id>/cases.json   per-check good and bad cases (self-test suite)
  incidents/<date>-<slug>/case.json  escaped defects the checks must catch
  incidents/README.md        incident format and recording policy
  rules/<name>.js            rule modules (tauri-command-registry, escape-dismissal, suppressions)
scripts/
  verify.js                  the runner
  check-registry.js          registry, required-manifest, hook and workflow validator
  check-suite.js             fixture and incident self-test suite
  check-docs.js              documentation surface check
  check-commit-messages.js   commit-subject language validator and CI range check
  check-notes.js             agent-note triplet and bilingual-pair hash guard
  check-test-inventory.js    static and live test inventory baseline guard
  verify-arch-boundaries.sh  layering and dependency boundary check
  verify-protocol-ts.sh      protocol regeneration and drift check
  lib/changed.js             pure changed-file helpers
  lib/output.js              pure output-bounding helpers
```

Fixtures and incidents are consumed by the self-test suite. Every active rule
needs a case that must find a violation and a case that must stay clean. The
fast tier runs the check library itself (`check-registry`, `check-suite`,
`check-unit-tests`, `check-docs`, `tauri-command-registry`, `escape-dismissal`,
`suppressions` and `test-inventory-fast`), so `pnpm verify:fast` validates the
check library and the documents that describe it; `pnpm verify --list` prints
the authoritative fast and full sets.

## Adding a check

1. Add an entry to `checks/registry.json` with every required field and an
   owner listed in `checks/required.json` `allowed_owners`. Use an existing
   command when possible; the runner owns sequencing, not tool logic.
2. Pin the new check's `id`, `kind`, `tier` and `command`/`module` in
   `checks/required.json` so it cannot be silently dropped or weakened.
3. Keep fast-tier work cheap. Put tests, builds, Clippy and protocol
   regeneration in the full tier.
4. Declare the blind spot honestly, and set `max_blind_spots` on rule checks
   whose unresolvable patterns should fail closed.
5. Add a fixture with a failing and a passing case for a new rule, and for a
   command check when the command accepts an isolated root; update
   `checks/test-manifest.json` if fixture counts or test suites grow.
6. Set `review_by` no further out than 365 days from today.
7. Run `pnpm verify:fast` and `pnpm verify`.

Never register `scripts/verify.js`, `pnpm verify`, `pnpm verify:fast` or
`pnpm verify:diff` as a check command; the runner rejects recursive
invocations as an invalid registry. The verification entry must not register
itself.

## Hook installation

```bash
pnpm hooks:install    # git config core.hooksPath .githooks
```

`.githooks/pre-commit` runs `pnpm verify:fast` and `.githooks/commit-msg`
validates the new subject through `node scripts/check-commit-messages.js --file
"$1"`. Installation is explicit and opt-in; the hooks are not installed
automatically, `--no-verify` bypasses them, and a push runs no local full gate.
CI remains authoritative, including the commit-message range check.

## CI, canary and ownership

- `.github/workflows/ci.yml` checks out with `fetch-depth: 0` so the
  commit-message range check can resolve its base, then runs exactly one gate
  step, `pnpm verify`, after a disk-free step that removes the runner image's
  unused preinstalled SDKs and prints `df -h /`, pnpm and Node setup,
  `pnpm install --frozen-lockfile`, the desktop
  system libraries, the Rust toolchain setup and the Rust cache. It triggers on
  push, pull request and merge queue, uses a concurrency group and a job
  timeout. Do not add a second direct invocation of an underlying gate command;
  register the check instead.
- `.github/workflows/verify-canary.yml` runs independently on the same triggers
  without invoking `pnpm verify` or `scripts/verify.js`. It executes
  `cargo fmt --all -- --check`, `pnpm exec biome check .`,
  `node scripts/check-registry.js`, `node scripts/check-suite.js`,
  `node --test checks/tests` and `cargo test --locked` directly so a tampered
  runner cannot hide a broken gate.
- `.github/CODEOWNERS` assigns repository maintainer review over `checks/`,
  `scripts/verify*`, `scripts/check-*`, `.github/`, `.githooks/`, `package.json`,
  `pnpm-workspace.yaml`, `biome.json`, `Cargo.toml` and `rust-toolchain.toml`.

## Toolchain pin

`rust-toolchain.toml` pins channel `1.94` with the `clippy` and `rustfmt`
components, matching the CI toolchain. Use the pinned toolchain locally so
formatting, Clippy and test results are stable across machines.
