import type {
  SshAgentState,
  SshKeyPolicy,
  SshKeySummary,
  SshKnownHostSummary,
  SshSignRequest,
} from "@braid/protocol-ts";

/** Host-side signing approval requests fail closed after two minutes. */
export const SIGN_REQUEST_TIMEOUT_MS = 120_000;

export const HOST_KEY_ALGORITHMS = [
  "ssh-ed25519",
  "ssh-rsa",
  "ecdsa-sha2-nistp256",
  "ecdsa-sha2-nistp384",
  "ecdsa-sha2-nistp521",
  "sk-ssh-ed25519@openssh.com",
] as const;

export type SshKeyStatus = "active" | "expired" | "exhausted";

/** Mirrors the host's expiry and use-limit checks in evaluate_sign_policy. */
export function sshKeyStatus(
  key: Pick<SshKeySummary, "policy" | "use_count">,
  nowMs: number,
): SshKeyStatus {
  const expiresAt = key.policy.expires_at ?? null;
  if (expiresAt !== null && expiresAt <= nowMs) {
    return "expired";
  }
  const maxUses = key.policy.max_uses ?? null;
  if (maxUses !== null && key.use_count >= maxUses) {
    return "exhausted";
  }
  return "active";
}

export type PolicySummary =
  | { status: "expired"; expiresAt: number }
  | { status: "exhausted"; useCount: number; maxUses: number }
  | {
      status: "active";
      autoApprove: boolean;
      allowedHosts: string[];
      allowedRepos: string[];
      allowedThreadIds: string[];
    };

/** Semantic policy summary pieces; the UI owns the translated wording. */
export function policySummary(
  key: Pick<SshKeySummary, "policy" | "use_count">,
  nowMs: number,
): PolicySummary {
  const status = sshKeyStatus(key, nowMs);
  if (status === "expired") {
    return { status, expiresAt: key.policy.expires_at ?? 0 };
  }
  if (status === "exhausted") {
    return {
      status,
      useCount: key.use_count,
      maxUses: key.policy.max_uses ?? 0,
    };
  }
  return {
    status,
    autoApprove: key.policy.auto_approve,
    allowedHosts: key.policy.allowed_hosts,
    allowedRepos: key.policy.allowed_repos,
    allowedThreadIds: key.policy.allowed_thread_ids,
  };
}

export function repoBasename(path: string): string {
  const trimmed = path.trim().replace(/\/+$/, "");
  const parts = trimmed.split("/").filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? trimmed;
}

/** Trim, strip trailing slashes, sort and deduplicate to match normalize_policy. */
export function normalizePolicyList(values: readonly string[]): string[] {
  const unique = new Set<string>();
  for (const value of values) {
    const normalized = value.trim().replace(/\/+$/, "");
    if (normalized.length > 0) {
      unique.add(normalized);
    }
  }
  return Array.from(unique).sort();
}

export function splitPolicyList(value: string): string[] {
  return value
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

export function normalizePolicyInput(value: string): string[] {
  return normalizePolicyList(splitPolicyList(value));
}

export function addPolicyListValue(value: string, entry: string): string {
  const existing = splitPolicyList(value);
  const normalizedEntry = entry.trim().replace(/\/+$/, "");
  const alreadyPresent = existing.some(
    (item) => item.replace(/\/+$/, "") === normalizedEntry,
  );
  if (normalizedEntry.length > 0 && !alreadyPresent) {
    existing.push(normalizedEntry);
  }
  return existing.join(", ");
}

export type PolicyDraft = {
  label: string;
  autoApprove: boolean;
  allowedHosts: string;
  allowedRepos: string;
  allowedThreads: string;
  maxUses: string;
  expiresAt: string;
};

export type PolicyDraftError =
  | "label_required"
  | "label_too_long"
  | "max_uses_invalid"
  | "expires_at_invalid";

export type PolicyDraftResult =
  | { ok: true; label: string; policy: SshKeyPolicy }
  | { ok: false; error: PolicyDraftError };

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

export function toLocalDateTimeInput(ms: number): string {
  const date = new Date(ms);
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(
    date.getDate(),
  )}T${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

export function policyDraftFromKey(key: SshKeySummary): PolicyDraft {
  const expiresAt = key.policy.expires_at ?? null;
  const maxUses = key.policy.max_uses ?? null;
  return {
    label: key.label,
    autoApprove: key.policy.auto_approve,
    allowedHosts: key.policy.allowed_hosts.join(", "),
    allowedRepos: key.policy.allowed_repos.join(", "),
    allowedThreads: key.policy.allowed_thread_ids.join(", "),
    maxUses: maxUses === null ? "" : String(maxUses),
    expiresAt: expiresAt === null ? "" : toLocalDateTimeInput(expiresAt),
  };
}

export function validateKeyLabel(
  label: string,
): "label_required" | "label_too_long" | null {
  const trimmed = label.trim();
  if (trimmed.length === 0) {
    return "label_required";
  }
  if (Array.from(trimmed).length > 80) {
    return "label_too_long";
  }
  return null;
}

export function validatePolicyDraft(draft: PolicyDraft): PolicyDraftResult {
  const labelError = validateKeyLabel(draft.label);
  if (labelError) {
    return { ok: false, error: labelError };
  }
  const maxRaw = draft.maxUses.trim();
  let maxUses: number | null = null;
  if (maxRaw !== "") {
    if (!/^\d+$/.test(maxRaw) || Number(maxRaw) < 1) {
      return { ok: false, error: "max_uses_invalid" };
    }
    maxUses = Number(maxRaw);
  }
  const expRaw = draft.expiresAt.trim();
  let expiresAt: number | null = null;
  if (expRaw !== "") {
    const parsed = new Date(expRaw).getTime();
    if (Number.isNaN(parsed)) {
      return { ok: false, error: "expires_at_invalid" };
    }
    expiresAt = parsed;
  }
  return {
    ok: true,
    label: draft.label.trim(),
    policy: {
      auto_approve: draft.autoApprove,
      allowed_thread_ids: normalizePolicyInput(draft.allowedThreads),
      allowed_repos: normalizePolicyInput(draft.allowedRepos),
      allowed_hosts: normalizePolicyInput(draft.allowedHosts),
      expires_at: expiresAt,
      max_uses: maxUses,
    },
  };
}

export function pendingRequestDeadline(
  request: Pick<SshSignRequest, "created_at">,
): number {
  return request.created_at + SIGN_REQUEST_TIMEOUT_MS;
}

export function pendingRequestRemainingMs(
  request: Pick<SshSignRequest, "created_at">,
  nowMs: number,
): number {
  return Math.max(0, pendingRequestDeadline(request) - nowMs);
}

export function formatCountdown(remainingMs: number): string {
  const totalSeconds = Math.max(0, Math.ceil(remainingMs / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${pad2(minutes)}:${pad2(seconds)}`;
}

export type AlwaysAllowEffect =
  | { kind: "trust_host"; hostFingerprint: string }
  | { kind: "enable_auto_approve"; keyLabel: string }
  | { kind: "append_thread"; threadId: string }
  | { kind: "append_host"; host: string };

/**
 * Exact policy and trust changes the host performs for approve_always on one
 * request, so the confirmation dialog can list them before anything changes.
 */
export function alwaysAllowEffects({
  request,
  state,
}: {
  request: SshSignRequest;
  state: Pick<SshAgentState, "keys" | "known_hosts">;
}): AlwaysAllowEffect[] {
  const effects: AlwaysAllowEffect[] = [];
  const hostFingerprint = request.host_fingerprint ?? null;
  if (
    request.reason === "unknown_host_key" &&
    hostFingerprint !== null &&
    hostFingerprint.length > 0 &&
    !state.known_hosts.some((host) => host.fingerprint === hostFingerprint)
  ) {
    effects.push({ kind: "trust_host", hostFingerprint });
  }
  const key = state.keys.find(
    (candidate) => candidate.key_id === request.key_id,
  );
  if (!key) {
    return effects;
  }
  effects.push({ kind: "enable_auto_approve", keyLabel: key.label });
  if (
    key.policy.allowed_thread_ids.length > 0 &&
    !key.policy.allowed_thread_ids.includes(request.thread_id)
  ) {
    effects.push({ kind: "append_thread", threadId: request.thread_id });
  }
  const hostLabel = request.host_label ?? null;
  if (
    hostLabel !== null &&
    hostLabel.length > 0 &&
    key.policy.allowed_hosts.length > 0 &&
    !key.policy.allowed_hosts.includes(hostLabel)
  ) {
    effects.push({ kind: "append_host", host: hostLabel });
  }
  return effects;
}

export function isUnknownHostRequest(
  request: Pick<SshSignRequest, "reason">,
): boolean {
  return request.reason === "unknown_host_key";
}

export function pendingRequestsForKey(
  requests: readonly SshSignRequest[],
  keyId: string,
): SshSignRequest[] {
  return requests.filter((request) => request.key_id === keyId);
}

export function validateHostPublicKey(
  publicKey: string,
): "required" | "invalid" | null {
  const trimmed = publicKey.trim();
  if (trimmed.length === 0) {
    return "required";
  }
  const parts = trimmed.split(/\s+/);
  if (parts.length < 2) {
    return "invalid";
  }
  const [algorithm, blob] = parts;
  if (!(HOST_KEY_ALGORITHMS as readonly string[]).includes(algorithm ?? "")) {
    return "invalid";
  }
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(blob ?? "")) {
    return "invalid";
  }
  return null;
}

export function findDuplicateKnownHost(
  hosts: readonly Pick<SshKnownHostSummary, "public_key">[],
  publicKey: string,
): boolean {
  const trimmed = publicKey.trim();
  return hosts.some((host) => host.public_key.trim() === trimmed);
}

export type ImportPrivateKeyError =
  | "required"
  | "invalid"
  | "passphrase_required";

function readUint32(bytes: Uint8Array, offset: number): number | null {
  if (offset + 4 > bytes.length) {
    return null;
  }
  const first = bytes[offset];
  const second = bytes[offset + 1];
  const third = bytes[offset + 2];
  const fourth = bytes[offset + 3];
  if (
    first === undefined ||
    second === undefined ||
    third === undefined ||
    fourth === undefined
  ) {
    return null;
  }
  return first * 0x1000000 + (second << 16) + (third << 8) + fourth;
}

/**
 * Reads the OpenSSH private key ciphername from the decoded binary header.
 * Returns null when the body cannot be decoded or does not match the
 * openssh-key-v1 framing, which leaves encryption detection to the host.
 */
function readOpenSshCipherName(privateKey: string): string | null {
  const beginMarker = "-----BEGIN OPENSSH PRIVATE KEY-----";
  const endMarker = "-----END OPENSSH PRIVATE KEY-----";
  const begin = privateKey.indexOf(beginMarker);
  const end = privateKey.indexOf(endMarker, begin + beginMarker.length);
  if (begin === -1 || end === -1) {
    return null;
  }
  const base64 = privateKey
    .slice(begin + beginMarker.length, end)
    .replace(/\s+/g, "");
  if (base64.length === 0 || typeof atob !== "function") {
    return null;
  }
  let bytes: Uint8Array;
  try {
    const binary = atob(base64);
    bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
  } catch {
    return null;
  }
  const magic = "openssh-key-v1\0";
  if (bytes.length < magic.length + 4) {
    return null;
  }
  for (let index = 0; index < magic.length; index += 1) {
    if (bytes[index] !== magic.charCodeAt(index)) {
      return null;
    }
  }
  const length = readUint32(bytes, magic.length);
  if (length === null || length === 0) {
    return null;
  }
  const start = magic.length + 4;
  if (start + length > bytes.length) {
    return null;
  }
  let cipher = "";
  for (let index = 0; index < length; index += 1) {
    const byte = bytes[start + index];
    if (byte === undefined || byte < 0x20 || byte > 0x7e) {
      return null;
    }
    cipher += String.fromCharCode(byte);
  }
  return cipher;
}

export function validateImportPrivateKey(
  privateKey: string,
  passphrase: string,
): ImportPrivateKeyError | null {
  const trimmed = privateKey.trim();
  if (trimmed.length === 0) {
    return "required";
  }
  const begin = trimmed.indexOf("-----BEGIN OPENSSH PRIVATE KEY-----");
  const end = trimmed.indexOf("-----END OPENSSH PRIVATE KEY-----");
  if (begin === -1 || end === -1 || end < begin) {
    return "invalid";
  }
  if (passphrase.trim().length > 0) {
    return null;
  }
  const cipher = readOpenSshCipherName(trimmed);
  if (cipher !== null && cipher !== "none") {
    return "passphrase_required";
  }
  return null;
}

export function formatDateTime(ms: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(ms);
}

export function formatDate(ms: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, {
    year: "numeric",
    month: "short",
    day: "numeric",
  }).format(ms);
}
