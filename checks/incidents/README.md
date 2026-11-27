# Incident corpus

An incident records a defect that escaped the gate and the check that must
catch it from now on. `node scripts/check-suite.js` replays every incident and
fails while no active check produces the expected failure, so a regression
cannot silently return.

## When to record one

Record an incident when a real defect reached a branch, a release or a
dependent change while every registered check passed. The record keeps the
original failure reproducible and gives the fixing change a regression test
that lives beside the checks rather than inside a single tool suite. Do not
record hypothetical or unreachable failures; a fixture already covers a check's
declared contract.

## Format

Each incident lives at `checks/incidents/<date>-<slug>/case.json`.

Rule-check incident:

```json
{
  "name": "native IPC call without a Rust command",
  "check": "tauri-command-registry",
  "files": {
    "src/features/example/view.tsx": "invoke(\"missing_command\");\n"
  },
  "changed": ["src/features/example/view.tsx"],
  "expect": { "findings": ["missing-command"] }
}
```

Command-check incident:

```json
{
  "name": "protocol crate depended on braid-core",
  "check": "arch-boundaries",
  "files": {
    "crates/braid-protocol/Cargo.toml": "[package]\nname = \"braid-protocol\"\n[dependencies]\nbraid-core = { path = \"../braid-core\" }\n"
  },
  "argv": ["bash", "{{root}}/scripts/verify-arch-boundaries.sh", "--root", "{{case}}"],
  "expect": { "exit": 1 }
}
```

| Field | Required | Meaning |
| --- | --- | --- |
| `name` | yes | Short incident description used in suite output. |
| `check` | yes | Registered check id that must catch the defect. |
| `files` | yes | Relative path to full file content, materialized in a fresh temporary directory. |
| `changed` | no | Changed-file list handed to a rule check; omitted means whole-repository scope (`null`). |
| `expect.findings` | rule or combined | Non-empty list of finding codes the check must produce, with multiplicity. |
| `expect.exit` | command or combined | Non-zero integer exit code the check must return. |
| `argv` | no | Command argv override for a command check, with `{{root}}` and `{{case}}` placeholders. |

`expect` must declare `expect.findings`, `expect.exit`, or both; `expect.exit`
may never be `0` because an incident must reproduce a failure.

A rule check is imported from the project root and called with
`{ root: caseDirectory, changedFiles }`. A command check runs its registered
command, or the incident `argv` when present, with the working directory at the
materialized case and the placeholders `{{root}}` (project root) and `{{case}}`
(case directory) expanded in every argument.

## Suite behavior

- For `expect.findings`, every expected finding code must appear in the check's
  findings at least as often as the incident lists it. A missing code fails the
  suite with a line naming the check and the incident.
- For `expect.exit`, the check's actual exit status must equal the expected
  non-zero exit code.
- An incident whose target check is frozen is reported as frozen and does not
  fail the suite until the freeze expires or is removed.
- An unknown target check, malformed `case.json` or materialization error fails
  the suite with a line naming the incident.
- `checks/test-manifest.json` enforces `min_incidents` so recorded incidents
  cannot be silently deleted.
