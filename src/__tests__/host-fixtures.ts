import type { HostDescriptor } from "@braid/protocol-ts";

type HostCapabilities = HostDescriptor["capabilities"];

/** Every host capability at its neutral value. */
export const defaultHostCapabilities = {
  supports_pty: false,
  supports_steering: true,
  supports_queued_messages: true,
  supports_paginated_diff: false,
  supports_attachments: false,
  max_attachment_bytes: 0,
  supports_sdk_bridge: false,
  supports_remote_fs: false,
  supports_diagnostics: false,
  supports_pr_sync: false,
  supports_handoff: false,
  supports_issue_sync: false,
  supports_workspace_reopen: false,
  supports_background_tasks: true,
  supports_browser: false,
  supports_native_browser_window: false,
  supports_browser_screencast: false,
  supports_browser_downloads: false,
  supports_browser_devtools: false,
  supports_cft_download: false,
  supports_plugins: false,
  browser_engine: "",
} satisfies HostCapabilities;

export type HostDescriptorOverrides = Omit<
  Partial<HostDescriptor>,
  "capabilities"
> & {
  capabilities?: Partial<HostCapabilities>;
};

/**
 * Builds a host descriptor fixture from neutral defaults. A new protocol
 * capability only has to be added once, here, instead of in every test file.
 */
export function makeHostDescriptor(
  overrides: HostDescriptorOverrides = {},
): HostDescriptor {
  const { capabilities, ...rest } = overrides;
  return {
    host_id: "local-host",
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 3,
    min_compatible_protocol: 3,
    available_providers: [],
    ...rest,
    capabilities: { ...defaultHostCapabilities, ...capabilities },
  };
}
