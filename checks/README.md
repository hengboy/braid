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
A rule that throws is a failure, never a pass.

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

`status` is `passed`, `failed` or `frozen`. `exitCode` is `null` for a frozen
check, a missing executable or a rule check. Everything that is not the report
goes to stderr.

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

## Layout

```text
checks/
  registry.json              registered checks and their metadata
  README.md                  this document
  tests/                     Node unit and behavior tests for the runner and rules
  fixtures/<check-id>/cases.json   per-rule good and bad cases (self-test suite)
  incidents/<date>-<slug>/case.json  escaped defects the checks must catch
  rules/<name>.js            diff-aware rule modules
scripts/
  verify.js                  the runner
  lib/changed.js             pure changed-file helpers
  lib/output.js              pure output-bounding helpers
```

Fixtures and incidents are consumed by the self-test suite. Every active rule
needs a case that must find a violation and a case that must stay clean.

## Adding a check

1. Add an entry to `checks/registry.json` with every required field. Use an
   existing command when possible; the runner owns sequencing, not tool logic.
2. Keep fast-tier work cheap. Put tests, builds, Clippy and protocol
   regeneration in the full tier.
3. Declare the blind spot honestly. A broad claim that cannot fail is worse
   than a narrow check with a named gap.
4. Add a fixture with a failing and a passing case for a new rule.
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
