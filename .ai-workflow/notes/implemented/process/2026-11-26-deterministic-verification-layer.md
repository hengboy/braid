# Agent Note: Deterministic verification layer

Status: implemented

English | [中文](2026-11-26-deterministic-verification-layer.zh.md)

## Problem

Braid previously verified itself through a growing list of hand-run commands: formatting, lint, type checks, the Rust and frontend suites, Clippy, the production bundle, protocol regeneration and the strict layering script. Nothing tied them together. CI listed the individual steps, documentation repeated them, and a local contributor could not reproduce a CI failure with one invocation. A new check also had no shared place to declare its owner, the failure class it covers, the class it knowingly ignores or when it must be re-reviewed, so the checks aged quietly and a drifted lint baseline went unnoticed.

## Decision

`pnpm verify` is the single verification entry for the repository. It is a dependency-free Node runner, `scripts/verify.js`, that reads `checks/registry.json`, executes the declared checks in order, stops at the first failure unless told otherwise, and prints one result per executed check plus a summary. Every substantive check stays an existing tool; the runner owns sequencing, metadata, diff selection, fixtures and output bounding only.

- Fast and full tiers. `pnpm verify:fast` runs formatting, lint, type checks and the check library's own tests; `pnpm verify` adds the Rust and frontend suites, Clippy, the production bundle, protocol drift and the strict layering check that needs the built bundle. Fast entries are declared first, so a cheap failure never waits behind a slow one.
- Registry metadata. Each entry declares `id`, `kind` (`command` with an argv array, or `rule` with an ESM module), `tier`, `covers`, `blind`, `owner`, `invariant` and `review_by`, plus optional `diff` and `frozen_until`. `scripts/check-registry.js` rejects a missing field, a duplicate id, a malformed or already past review or freeze date, a command that re-enters the verification entry, a fixture directory with no registered check, and a CI file without exactly one `run: pnpm verify` step or with any other direct gate command.
- Diff scope. `--diff` takes the changed set from `HEAD`; `--diff-base <ref>` overrides the base and implies `--diff`. The set is the union of tracked modifications and untracked files, repo-relative, sorted and deduplicated, and reaches only checks marked `diff` as a newline-separated `BRAID_VERIFY_CHANGED_FILES`. An empty set yields zero findings, while a whole-repository run passes no set at all, so a rule cannot mistake "nothing changed" for "nothing to inspect".
- Bounded, actionable output. A failure prints the check id, the exact reproduced command and a bounded tail of that command's combined output, 80 lines by default; `--json` replaces this with one object carrying status, duration and exit code per check. Exit `0` means every executed check passed, `1` means a check failed, including a missing executable or a rule that threw, and `2` means an invalid invocation, an invalid registry or an unavailable diff input.
- Fixture self-tests and the incident corpus. `scripts/check-suite.js` materializes declarative cases from `checks/fixtures/<check-id>/cases.json` in temporary directories, runs the command or rule there and compares exit codes and finding-code multisets. Every active rule needs a failing and a clean direction. `checks/incidents/<date>-<slug>/case.json` replays a defect that really escaped and asserts the check still catches it.
- Temporary freeze valve. `frozen_until` reports a check as frozen through that UTC date, skips it and never spawns its command or imports its module; the metadata gate fails an expired freeze, so freezing buys time for a known-broken check instead of silently passing it.
- Opt-in hook. `pnpm hooks:install` points `core.hooksPath` at `.githooks`, whose `pre-commit` runs `pnpm verify:fast`. Installation is explicit, and CI remains the authority.
- Pinned toolchain. `rust-toolchain.toml` pins channel `1.94` with the `clippy` and `rustfmt` components, matching CI, so formatting and lint verdicts do not depend on the machine. CI runs a single `pnpm verify` gate step on push, pull request and merge queue.

## Alternatives considered

- A shell-only `make check`: declined because changed-file selection, structured output, declarative fixtures and rule modules would all be reimplemented in shell and be harder to test than a small Node program.
- A third-party task runner such as Turborepo, Nx or lefthook: declined because it adds a dependency and a supply-chain surface while the registry, the diff contract and the second-order self-tests still have to be written.
- Diff-only enforcement without a normalization pass: declined because the repository already carried unformatted Rust files and Clippy findings; formatting and lint were normalized once so a whole-repository gate can be trusted, instead of narrowing every check to the changed set.
- Deferring Clippy: declined because Rust linting is table stakes for a production gate and the remaining findings were bounded.
- `cargo-nextest` or a custom test harness: declined because the existing test commands are deterministic, already covered by CI and need no new runner.

## Consequences

- Registry review dates are recurring maintenance. Each check carries a `review_by` date no further out than the next annual review, and the metadata gate fails once it passes, so the gate cannot silently age.
- The hook is opt-in and CI stays authoritative. A fresh clone without `pnpm hooks:install` gains no local gate, and integration is blocked by the single CI step rather than by a developer's hook configuration.
- Every failure prints a reproducible command. A failing check can be rerun verbatim outside the runner, and extending the gate means adding a registry entry with fixtures, not editing the runner.
- The check library tests itself. `check-registry`, `check-suite` and `check-unit-tests` are fast-tier entries, so `pnpm verify:fast` validates the gate's metadata, fixtures and runner before any product check runs.
