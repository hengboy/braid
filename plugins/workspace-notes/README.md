# Workspace Notes

A sandboxed UI plugin that contributes a component-tree panel rendered by the Braid host with native components and strict content security policy.

## Contributions

- Panel `workspace-notes` backed by `ui/panel.json` using host-drawn `PluginUiTreeNode` components.
- Settings: `note_title` and `show_timestamps`.

## Skills

- `/notes-capture` — Capture the current findings as a structured workspace note.

## Runtime

The package declares the `sandboxed-ui` execution profile. It has no `main` entrypoint, no sidecar process and no privileged capabilities.
