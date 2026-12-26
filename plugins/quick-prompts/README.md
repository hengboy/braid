# Quick Prompts

A declarative Braid plugin that contributes reusable prompt presets, palette commands and tone settings without launching any code process.

## Contributions

- Commands: `quick-prompts.explain`, `quick-prompts.review`, `quick-prompts.verify`.
- Composer mentions: `@prompt:explain`, `@prompt:review`, `@prompt:verify`.
- Settings: `default_tone` and `include_verification`.

## Skills

- `/prompt-review` — Review a draft prompt for clarity, ambiguity and missing constraints.
- `/prompt-verify` — Attach a reproducible verification step to a prompt preset.

## Runtime

The package declares the `declarative` execution profile. It has no `main` entrypoint and no panels.
