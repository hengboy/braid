import type { SessionAccessScope, SessionCapability } from "@braid/protocol-ts";

/** One per-session host capability the operator can authorize in Access Scope. */
export type SessionCapabilityDefinition = {
  id: SessionCapability;
  label: string;
  descriptionOn: string;
  descriptionOff: string;
  badge?: string;
  modalBadge?: string;
  risk?: "high";
};

/** Canonical display order; mirrors `braid_core::isolation::ALL_SESSION_CAPABILITIES`. */
export const SESSION_CAPABILITIES: readonly SessionCapabilityDefinition[] = [
  {
    id: "signing",
    label: "Signing & Keys",
    descriptionOn:
      "On: read-only ~/.ssh/config, ssh-agent and gpg-agent signing.",
    descriptionOff: "Off: SSH and GPG agent signing are unavailable.",
    badge: "Private keys stay blocked",
    modalBadge: "Private keys blocked",
  },
  {
    id: "terminal",
    label: "Terminal Access",
    descriptionOn:
      "On: shell profiles, startup files and history are available.",
    descriptionOff:
      "Off: shell profiles, startup files and shell history are unavailable.",
  },
  {
    id: "docker",
    label: "Containers & Docker",
    descriptionOn:
      "On: Docker, OrbStack, Colima and Podman sockets, clients and ~/.docker.",
    descriptionOff:
      "Off: container sockets, clients and ~/.docker are unavailable.",
  },
  {
    id: "browser",
    label: "Browser Access",
    descriptionOn:
      "On: browser temp files, profiles, caches and automation browsers.",
    descriptionOff:
      "Off: browser profiles, temp sockets and automation browser caches are unavailable.",
  },
  {
    id: "git",
    label: "Git & GitHub CLI",
    descriptionOn:
      "On: ~/.gitconfig, git credentials, ~/.config/gh and trusted repository hooks.",
    descriptionOff:
      "Off: git credential configs, GitHub CLI config and repository hooks are unavailable.",
  },
  {
    id: "dev_tools",
    label: "Development Tools",
    descriptionOn:
      "On: writable Cargo, Go, npm, pnpm, uv, Gradle, Maven and Xcode/Simulator caches and state.",
    descriptionOff:
      "Off: development caches and Xcode/Simulator state stay read-only or unavailable.",
  },
  {
    id: "desktop",
    label: "Desktop Interaction",
    descriptionOn:
      "On: open files and URLs, clipboard, GUI session and screen capture.",
    descriptionOff:
      "Off: host app launching, clipboard, GUI session and screen capture are unavailable.",
  },
  {
    id: "automation",
    label: "App Automation",
    descriptionOn:
      "On: Apple Events and osascript control of other applications.",
    descriptionOff:
      "Off: Apple Events and osascript app control are unavailable.",
    risk: "high",
  },
  {
    id: "cloud",
    label: "Cloud CLI Credentials",
    descriptionOn:
      "On: AWS, GCP, Azure, Kubernetes and OCI configs and credentials.",
    descriptionOff: "Off: cloud CLI configs and credentials are unavailable.",
    risk: "high",
  },
  {
    id: "global_install",
    label: "Global Installs",
    descriptionOn:
      "On: writable Homebrew, /usr/local and user global install directories.",
    descriptionOff:
      "Off: global toolchain and package install directories stay read-only.",
    risk: "high",
  },
];

const LEGACY_CAPABILITIES: Record<string, SessionCapability> = {
  ssh_agent: "signing",
  dev_caches: "dev_tools",
};

const KNOWN_CAPABILITIES = new Set<string>(
  SESSION_CAPABILITIES.map((capability) => capability.id),
);

/** Drops unknown values and returns the canonical order. */
export function normalizeSessionCapabilities(
  values: readonly string[] | null | undefined,
): SessionCapability[] {
  const present = new Set(
    (values ?? [])
      .map((value) => LEGACY_CAPABILITIES[value] ?? value)
      .filter((value): value is SessionCapability =>
        KNOWN_CAPABILITIES.has(value),
      ),
  );
  return SESSION_CAPABILITIES.map((capability) => capability.id).filter(
    (capability) => present.has(capability),
  );
}

/**
 * Effective capability list of one scope, keeping the legacy SSH flag readable
 * when an older host does not send `capabilities`.
 */
export function scopeSessionCapabilities(
  scope:
    | Pick<SessionAccessScope, "capabilities" | "ssh_agent_access">
    | null
    | undefined,
): SessionCapability[] {
  const values = [...(scope?.capabilities ?? [])];
  if (scope?.ssh_agent_access) {
    values.push("signing");
  }
  return normalizeSessionCapabilities(values);
}

/** Adds or removes one capability, preserving canonical order. */
export function toggleSessionCapability(
  current: readonly SessionCapability[],
  capability: SessionCapability,
  enabled: boolean,
): SessionCapability[] {
  const next = new Set(current);
  if (enabled) {
    next.add(capability);
  } else {
    next.delete(capability);
  }
  return normalizeSessionCapabilities([...next]);
}
