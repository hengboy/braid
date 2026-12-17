import type { SessionAccessScope, SessionCapability } from "@braid/protocol-ts";

/** One per-session host capability the operator can authorize in Access Scope. */
export type SessionCapabilityDefinition = {
  id: SessionCapability;
  label: string;
  descriptionOn: string;
  descriptionOff: string;
  badge?: string;
  modalBadge?: string;
};

/** Canonical display order; mirrors `braid_core::isolation::ALL_SESSION_CAPABILITIES`. */
export const SESSION_CAPABILITIES: readonly SessionCapabilityDefinition[] = [
  {
    id: "ssh_agent",
    label: "SSH Agent Access",
    descriptionOn: "On: read-only ~/.ssh/config and ssh-agent signing.",
    descriptionOff: "Off: ~/.ssh/config and ssh-agent are unavailable.",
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
    label: "Docker Access",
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
      "On: ~/.gitconfig, git credentials and ~/.config/gh are available.",
    descriptionOff:
      "Off: git credential configs and GitHub CLI config are unavailable.",
  },
  {
    id: "dev_caches",
    label: "Development Caches",
    descriptionOn:
      "On: writable Cargo, Go, npm, pnpm, uv, Gradle and Maven caches.",
    descriptionOff:
      "Off: development tool caches stay read-only or unavailable.",
  },
];

const KNOWN_CAPABILITIES = new Set<string>(
  SESSION_CAPABILITIES.map((capability) => capability.id),
);

/** Drops unknown values and returns the canonical order. */
export function normalizeSessionCapabilities(
  values: readonly string[] | null | undefined,
): SessionCapability[] {
  const present = new Set(
    (values ?? []).filter((value): value is SessionCapability =>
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
    values.push("ssh_agent");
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
