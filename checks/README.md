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
| `owner` | yes | Team or layer responsible for keeping the check current. |
| `invariant` | yes | Condition that must hold when the check passes. |
| `review_by` | yes | `YYYY-MM-DD` date after which the check must be renewed or removed. |
| `diff` | no | When `true`, the check receives `BRAID_VERIFY_CHANGED_FILES`. |
| `frozen_until` | no | `YYYY-MM-DD` date until which the check reports `frozen` and is not run. |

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
A rule that throws is a failure, never a pass. A rule may also return a
`blindSpots` array; that array is internal metadata for the rule's own fixture
and unit tests and the runner does not print it.

## Tiers

- `fast` — formatting, lint, types and the verification system's own tests. It
  must stay cheap enough for a pre-commit hook and the inner loop.
- `full` — fast tier plus Rust and frontend tests, Clippy, the production
  build, protocol drift and architecture boundaries.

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
| `--tail <lines>` | Maximum lines in each failure block, including the reproduced command line. Default `80`. |
| `--list` | Print every registered id, tier, kind and frozen state, then exit 0. |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Every executed check passed. Frozen checks count as not executed. |
| `1` | At least one check failed, including a missing executable and a rule that threw. |
| `2` | Invalid invocation, invalid registry or an unavailable diff input such as missing `git`. |

A missing tool is a failed check, never a skip and never a pass. A rule that
throws is exit `1`, never `0`.

## Output

Normal mode prints `PASS`, `FAIL` or `FROZEN` per check, then a summary. A
failure prints the check id, the exact command, a bounded tail of that
command's combined output, and the summary. Output is never unbounded.

`--json` prints exactly one JSON object on stdout:

```json
{
  "ok": true,
  "checks": [
    { "id": "rust-fmt", "status": "passed", "durationMs": 412, "exitCode": 0 }
  ]
}
```

`status` is `passed`, `failed` or `frozen`. `exitCode` is the spawned process
exit code for a command check and `0` or `1` for a rule check; it is `null` only
for a frozen check, a missing executable and a rule module that cannot be called.
Everything that is not the report goes to stderr.

## Diff scope and environment

With `--diff`, the changed-file set is the union of:

- `git diff --name-only HEAD`, or `git diff --name-only <ref>` with
  `--diff-base`;
- `git ls-files --others --exclude-standard`, so untracked files are included.

Paths are repo-relative, deduplicated and sorted. A git failure or a missing
git executable exits 2. An empty set is valid: diff-scoped checks receive an
empty array and produce zero findings, while a whole-repository run passes
`changedFiles: null` to rules and never the empty array.

Entries with `"diff": true` receive the set in `BRAID_VERIFY_CHANGED_FILES` as
newline-separated paths with no trailing newline. Other checks do not receive
the variable. A check must be marked `diff` before it may rely on it.

## Freeze semantics

`frozen_until` compares against the current UTC date as `YYYY-MM-DD`.
`frozen_until` equal to today still skips the check; the previous day no longer
does. A frozen check is reported, contributes status `frozen` in JSON, and its
command is never spawned and its rule module is never imported. Freezing is an
escape hatch for a known-broken check, not a pass: the metadata gate rejects an
expired freeze.

## Metadata validation

`node scripts/check-registry.js [--today YYYY-MM-DD]` validates
`checks/registry.json`, the fixture directories under `checks/fixtures/` and
`.github/workflows/ci.yml` without running any check. `--today` supplies the
UTC comparison date and defaults to the current UTC date.

It rejects:

- a missing `id`, `kind`, `tier`, `covers`, `blind`, `owner`, `invariant` or
  `review_by` field, and a malformed command or module;
- a duplicate check identifier;
- a `review_by` or `frozen_until` value that is not a valid `YYYY-MM-DD` date,
  or that falls before the supplied UTC today;
- a command or rule module that re-enters `scripts/verify.js` or `pnpm verify`;
- a fixture directory with no registered check, and a rule check with no
  fixture directory;
- CI text without exactly one `run: pnpm verify` step, or with any other direct
  gate command such as `cargo test|clippy|fmt`,
  `pnpm test|build|typecheck|lint`, `biome`, `scripts/verify-*`,
  `node scripts/verify.js` or `node --test`.

Every problem prints one line naming the check id (or `registry`) and the field.
Exit `0` is clean, `1` reports at least one metadata problem and `2` marks an
invalid invocation.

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

The suite materializes the files, runs the target check the same way as a
fixture case and requires every listed finding code to appear with the expected
multiplicity. A missing finding fails with a line naming the check and the
incident. A frozen target check is reported as frozen and does not fail the
suite. See `checks/incidents/README.md` for when to record one.

The suite exits `0` when every executed case, rule direction and incident
matches and `1` on any mismatch, malformed input or unknown check; it always
prints a final summary.

## Native IPC command registry rule

`tauri-command-registry` is a diff-scoped rule over the desktop shell's native
IPC surface. It collects `#[tauri::command]` functions from
`src-tauri/src/**/*.rs`, `tauri::generate_handler![...]` entries from
`src-tauri/src/lib.rs` and literal `invoke("name")` or `invoke<T>("name")` call
sites from `src/**/*.ts` and `src/**/*.tsx`, then reports:

| Code | Meaning |
| --- | --- |
| `missing-command` | A literal `invoke` name has no `#[tauri::command]` function. One finding per call site. |
| `unregistered-command` | A command function is absent from `tauri::generate_handler!`. |
| `orphan-registration` | A handler entry has no command function. |

A dynamic first argument, an `invoke` call whose argument cannot be proven to
be a string literal, commands produced by macros, macro-generated registrations
and item forms the attribute-to-`fn` scan does not recognize, such as a
block-comment separator or `const fn`, are blind spots, never findings. Findings
are ordered by path, line and code.

With `changedFiles: null` the rule scans the whole repository. An array,
including an empty one, restricts findings to those repo-relative paths after
every finding is computed, so an empty array yields zero findings. The rule
throws when a discovered file cannot be read, and a throw is a failed check,
never a pass.

Its fixture is `checks/fixtures/tauri-command-registry/cases.json` and the
recorded escaped defect is
`checks/incidents/2026-11-26-native-ipc-registration/case.json`.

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

## Architecture check root

`bash scripts/verify-arch-boundaries.sh [--strict-final] [--root <dir>]`
validates the repository by default. `--root <dir>` validates the given
directory instead, which lets a fixture exercise the real script against a
synthetic tree; it is mutually exclusive with `--strict-final`. An unknown
argument or a missing `--root` value exits `2`.

## Layout

```text
checks/
  registry.json              registered checks and their metadata
  README.md                  this document
  tests/                     Node unit and behavior tests for the runner, diff scope and metadata validator
  fixtures/<check-id>/cases.json   per-check good and bad cases (self-test suite)
  incidents/<date>-<slug>/case.json  escaped defects the checks must catch
  incidents/README.md        incident format and recording policy
  rules/<name>.js            diff-aware rule modules
scripts/
  verify.js                  the runner
  check-registry.js          registry, fixture and CI metadata validator
  check-suite.js             fixture and incident self-test suite
  check-docs.js              documentation surface check
  lib/changed.js             pure changed-file helpers
  lib/output.js              pure output-bounding helpers
```

Fixtures and incidents are consumed by the self-test suite. Every active rule
needs a case that must find a violation and a case that must stay clean. The
fast tier registers `check-registry`, `check-suite`, `check-unit-tests` and
`check-docs`, so `pnpm verify:fast` validates the check library itself and the
documents that describe it.

## Adding a check

1. Add an entry to `checks/registry.json` with every required field. Use an
   existing command when possible; the runner owns sequencing, not tool logic.
2. Keep fast-tier work cheap. Put tests, builds, Clippy and protocol
   regeneration in the full tier.
3. Declare the blind spot honestly. A broad claim that cannot fail is worse
   than a narrow check with a named gap.
4. Add a fixture with a failing and a passing case for a new rule, and for a
   command check when the command accepts an isolated root.
5. Set `review_by` no further out than the next annual review.
6. Run `pnpm verify:fast` and `pnpm verify`.

Never register `scripts/verify.js`, `pnpm verify`, `pnpm verify:fast` or
`pnpm verify:diff` as a check command; the runner rejects recursive
invocations as an invalid registry. The verification entry must not register
itself.

## Hook installation

```bash
pnpm hooks:install    # git config core.hooksPath .githooks
```

`.githooks/pre-commit` runs `pnpm verify:fast` from the repository root.
Installation is explicit and opt-in; the hook is not installed automatically.
CI remains authoritative.

## CI

`.github/workflows/ci.yml` runs exactly one gate step, `pnpm verify`, after
checkout, pnpm and Node setup, `pnpm install --frozen-lockfile`, the desktop
system libraries, the Rust toolchain setup and the Rust cache. It triggers on
push, pull request and merge queue, uses a concurrency group and a job timeout.
Do not add a second direct invocation of an underlying gate command; register
the check instead.

## Toolchain pin

`rust-toolchain.toml` pins channel `1.94` with the `clippy` and `rustfmt`
components, matching the CI toolchain. Use the pinned toolchain locally so
formatting, Clippy and test results are stable across machines.
