import type {
  SshAgentState,
  SshKeyPolicy,
  SshKeySummary,
  SshKnownHostSummary,
  SshSignRequest,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  HostSettingsDialog,
  SshAgentSettings,
  SshSignApprovalDialog,
} from "../features/hosts";
import {
  addPolicyListValue,
  alwaysAllowEffects,
  findDuplicateKnownHost,
  formatCountdown,
  normalizePolicyList,
  type PolicyDraft,
  pendingRequestDeadline,
  pendingRequestRemainingMs,
  policyDraftFromKey,
  policySummary,
  sshKeyStatus,
  validateHostPublicKey,
  validateImportPrivateKey,
  validatePolicyDraft,
} from "../features/hosts/sshAgentModel";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";

const BASE_POLICY: SshKeyPolicy = {
  auto_approve: false,
  allowed_thread_ids: [],
  allowed_repos: [],
  allowed_hosts: [],
  expires_at: null,
  max_uses: null,
};

function makeKey(overrides: Partial<SshKeySummary> = {}): SshKeySummary {
  const policy = { ...BASE_POLICY, ...(overrides.policy ?? {}) };
  return {
    key_id: "k1",
    label: "Work key",
    algorithm: "ssh-ed25519",
    public_key:
      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIWorkKeyExample work@braid",
    fingerprint: "SHA256:work",
    comment: "work@braid",
    use_count: 0,
    created_at: 1_000,
    updated_at: 1_000,
    ...overrides,
    policy,
  };
}

function makeHost(
  overrides: Partial<SshKnownHostSummary> = {},
): SshKnownHostSummary {
  return {
    fingerprint: "SHA256:host",
    host: "github.com",
    algorithm: "ssh-ed25519",
    public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKey github.com",
    created_at: 1_000,
    updated_at: 2_000,
    ...overrides,
  };
}

function makeRequest(overrides: Partial<SshSignRequest> = {}): SshSignRequest {
  return {
    request_id: "sshsign_1",
    thread_id: "thread-1",
    key_id: "k1",
    key_label: "Work key",
    fingerprint: "SHA256:work",
    algorithm: "ssh-ed25519",
    reason: "unknown_host_key",
    host_fingerprint: "SHA256:host",
    host_label: null,
    repo_path: "/repo",
    data_sha256: "abcdef0123456789abcdef0123456789",
    created_at: Date.now(),
    ...overrides,
  };
}

function makeState(overrides: Partial<SshAgentState> = {}): SshAgentState {
  return {
    settings: { enabled: true, revision: 3 },
    keys: [makeKey()],
    known_hosts: [],
    pending_sign_requests: [],
    ...overrides,
  };
}

const disabledState: SshAgentState = {
  settings: { enabled: false, revision: 0 },
  keys: [],
  known_hosts: [],
  pending_sign_requests: [],
};

function uint32BigEndian(value: number): number[] {
  return [
    (value >>> 24) & 0xff,
    (value >>> 16) & 0xff,
    (value >>> 8) & 0xff,
    value & 0xff,
  ];
}

function openSshString(text: string): number[] {
  const bytes = Array.from(text, (character) => character.charCodeAt(0));
  return [...uint32BigEndian(bytes.length), ...bytes];
}

function makeOpenSshPrivateKey(
  cipher: string,
  kdf = cipher === "none" ? "none" : "bcrypt",
  comment = "",
): string {
  const bytes = [
    ...Array.from("openssh-key-v1\0", (character) => character.charCodeAt(0)),
    ...openSshString(cipher),
    ...openSshString(kdf),
    ...openSshString(kdf === "none" ? "" : "bcrypt-salt"),
    ...uint32BigEndian(1),
    ...openSshString("ssh-ed25519"),
    ...openSshString(comment),
  ];
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  const base64 = btoa(binary);
  const wrapped = base64.match(/.{1,70}/g)?.join("\n") ?? base64;
  return [
    "-----BEGIN OPENSSH PRIVATE KEY-----",
    wrapped,
    "-----END OPENSSH PRIVATE KEY-----",
  ].join("\n");
}

const VALID_PRIVATE_KEY = makeOpenSshPrivateKey("none");
const ENCRYPTED_PRIVATE_KEY = makeOpenSshPrivateKey("aes256-ctr", "bcrypt");

function installClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

afterEach(() => {
  vi.useRealTimers();
});

describe("sshAgentModel", () => {
  it("normalizes policy lists like the host", () => {
    expect(
      normalizePolicyList([
        " github.com ",
        "gitlab.com/",
        "github.com",
        "/Users/me/repo///",
        "   ",
        "",
      ]),
    ).toEqual(["/Users/me/repo", "github.com", "gitlab.com"]);
    expect(addPolicyListValue("github.com, gitlab.com/", "github.com")).toBe(
      "github.com, gitlab.com/",
    );
    expect(addPolicyListValue("github.com", "gitlab.com")).toBe(
      "github.com, gitlab.com",
    );
  });

  it("validates policy drafts and emits a normalized policy", () => {
    const draft: PolicyDraft = {
      label: "  Work key  ",
      autoApprove: true,
      allowedHosts: "github.com, gitlab.com/",
      allowedRepos: "/Users/me/repo/",
      allowedThreads: "thread-2\nthread-1\nthread-2",
      maxUses: "5",
      expiresAt: "2026-12-25T18:00",
    };
    const result = validatePolicyDraft(draft);
    expect(result).toEqual({
      ok: true,
      label: "Work key",
      policy: {
        auto_approve: true,
        allowed_hosts: ["github.com", "gitlab.com"],
        allowed_repos: ["/Users/me/repo"],
        allowed_thread_ids: ["thread-1", "thread-2"],
        max_uses: 5,
        expires_at: new Date("2026-12-25T18:00").getTime(),
      },
    });
    expect(
      validatePolicyDraft({ ...draft, label: "   ", maxUses: "" }),
    ).toEqual({ ok: false, error: "label_required" });
    expect(
      validatePolicyDraft({ ...draft, label: "x".repeat(81), maxUses: "" }),
    ).toEqual({ ok: false, error: "label_too_long" });
    expect(validatePolicyDraft({ ...draft, label: "A", maxUses: "0" })).toEqual(
      { ok: false, error: "max_uses_invalid" },
    );
    expect(
      validatePolicyDraft({ ...draft, label: "A", maxUses: "1.5" }),
    ).toEqual({ ok: false, error: "max_uses_invalid" });
    expect(
      validatePolicyDraft({ ...draft, label: "A", expiresAt: "not-a-date" }),
    ).toEqual({ ok: false, error: "expires_at_invalid" });
    expect(
      validatePolicyDraft({ ...draft, label: "A", maxUses: "", expiresAt: "" }),
    ).toMatchObject({
      ok: true,
      policy: { max_uses: null, expires_at: null },
    });
  });

  it("round-trips a key policy into an editor draft", () => {
    const expiresAt = new Date(2026, 11, 25, 18, 0).getTime();
    const key = makeKey({
      label: "Deploy",
      policy: {
        auto_approve: true,
        allowed_hosts: ["github.com"],
        allowed_repos: ["/repo/a"],
        allowed_thread_ids: ["thread-1"],
        max_uses: 9,
        expires_at: expiresAt,
      },
      use_count: 2,
    });
    expect(policyDraftFromKey(key)).toMatchObject({
      label: "Deploy",
      autoApprove: true,
      allowedHosts: "github.com",
      allowedRepos: "/repo/a",
      allowedThreads: "thread-1",
      maxUses: "9",
      expiresAt: "2026-12-25T18:00",
    });
  });

  it("classifies expired, exhausted and active keys", () => {
    const now = 10_000;
    const expired = makeKey({
      policy: { ...BASE_POLICY, expires_at: now },
    });
    const exhausted = makeKey({
      policy: { ...BASE_POLICY, max_uses: 3 },
      use_count: 3,
    });
    const active = makeKey({
      policy: {
        ...BASE_POLICY,
        auto_approve: true,
        allowed_hosts: ["github.com"],
        expires_at: now + 1_000,
        max_uses: 4,
      },
      use_count: 3,
    });
    expect(sshKeyStatus(expired, now)).toBe("expired");
    expect(sshKeyStatus(exhausted, now)).toBe("exhausted");
    expect(sshKeyStatus(active, now)).toBe("active");
    expect(policySummary(expired, now)).toEqual({
      status: "expired",
      expiresAt: now,
    });
    expect(policySummary(exhausted, now)).toEqual({
      status: "exhausted",
      useCount: 3,
      maxUses: 3,
    });
    expect(policySummary(active, now)).toEqual({
      status: "active",
      autoApprove: true,
      allowedHosts: ["github.com"],
      allowedRepos: [],
      allowedThreadIds: [],
    });
  });

  it("computes deadlines and clamps the mm:ss countdown", () => {
    const request = makeRequest({ created_at: 5_000 });
    expect(pendingRequestDeadline(request)).toBe(125_000);
    expect(pendingRequestRemainingMs(request, 5_000)).toBe(120_000);
    expect(pendingRequestRemainingMs(request, 200_000)).toBe(0);
    expect(formatCountdown(120_000)).toBe("02:00");
    expect(formatCountdown(61_000)).toBe("01:01");
    expect(formatCountdown(1)).toBe("00:01");
    expect(formatCountdown(0)).toBe("00:00");
    expect(formatCountdown(-5_000)).toBe("00:00");
  });

  it("lists the exact always-allow changes", () => {
    const key = makeKey({
      policy: {
        ...BASE_POLICY,
        allowed_hosts: ["github.com"],
        allowed_thread_ids: ["other-thread"],
      },
    });
    const request = makeRequest({
      reason: "unknown_host_key",
      thread_id: "thread-1",
      host_fingerprint: "SHA256:new-host",
      host_label: "gitlab.com",
    });
    expect(
      alwaysAllowEffects({
        request,
        state: makeState({ keys: [key], known_hosts: [] }),
      }),
    ).toEqual([
      { kind: "trust_host", hostFingerprint: "SHA256:new-host" },
      { kind: "enable_auto_approve", keyLabel: "Work key" },
      { kind: "append_thread", threadId: "thread-1" },
      { kind: "append_host", host: "gitlab.com" },
    ]);
    const alreadyTrusted = makeHost({ fingerprint: "SHA256:new-host" });
    const knownKey = makeKey({ policy: BASE_POLICY });
    expect(
      alwaysAllowEffects({
        request: makeRequest({
          reason: "policy_requires_approval",
          host_fingerprint: "SHA256:new-host",
          thread_id: "other-thread",
        }),
        state: makeState({ keys: [knownKey], known_hosts: [alreadyTrusted] }),
      }),
    ).toEqual([{ kind: "enable_auto_approve", keyLabel: "Work key" }]);
  });

  it("validates imported private keys and host public keys", () => {
    expect(validateImportPrivateKey("", "")).toBe("required");
    expect(validateImportPrivateKey("not a key", "")).toBe("invalid");
    expect(validateImportPrivateKey(ENCRYPTED_PRIVATE_KEY, "")).toBe(
      "passphrase_required",
    );
    expect(
      validateImportPrivateKey(ENCRYPTED_PRIVATE_KEY, "secret"),
    ).toBeNull();
    expect(validateImportPrivateKey(VALID_PRIVATE_KEY, "")).toBeNull();
    expect(
      validateImportPrivateKey(
        makeOpenSshPrivateKey("none", "none", "ENCRYPTED"),
        "",
      ),
    ).toBeNull();
    expect(
      validateImportPrivateKey(
        "-----BEGIN OPENSSH PRIVATE KEY-----\nENCRYPTED\n-----END OPENSSH PRIVATE KEY-----",
        "",
      ),
    ).toBeNull();
    expect(
      validateImportPrivateKey(
        "-----BEGIN OPENSSH PRIVATE KEY-----\n!!!!\n-----END OPENSSH PRIVATE KEY-----",
        "",
      ),
    ).toBeNull();

    expect(validateHostPublicKey("")).toBe("required");
    expect(validateHostPublicKey("ssh-rsa")).toBe("invalid");
    expect(validateHostPublicKey("ssh-dss AAAAB3Nza")).toBe("invalid");
    expect(validateHostPublicKey("ssh-rsa not_base64")).toBe("invalid");
    expect(
      validateHostPublicKey("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5"),
    ).toBeNull();
    expect(
      validateHostPublicKey("sk-ssh-ed25519@openssh.com AAAAC3NzaC1lZDI1NTE5"),
    ).toBeNull();
    expect(
      findDuplicateKnownHost(
        [makeHost({ public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5" })],
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5",
      ),
    ).toBe(true);
    expect(
      findDuplicateKnownHost(
        [makeHost({ public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5" })],
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE1",
      ),
    ).toBe(false);
  });
});

describe("SshAgentSettings", () => {
  it("toggles the host switch with the current revision", async () => {
    const onUpdateSettings = vi.fn(async (enabled: boolean) => ({
      ...disabledState,
      settings: { enabled, revision: 1 },
    }));
    render(
      <SshAgentSettings
        state={disabledState}
        onUpdateSettings={onUpdateSettings}
      />,
    );
    fireEvent.click(
      screen.getByRole("switch", { name: "Enable built-in SSH Agent" }),
    );
    await waitFor(() => expect(onUpdateSettings).toHaveBeenCalledWith(true, 0));
    expect(await screen.findByText("Running")).toBeInTheDocument();
    expect(screen.getByText(/Built-in SSH Agent enabled/)).toBeInTheDocument();
  });

  it("confirms disabling and keeps pending requests", async () => {
    const state = makeState({
      settings: { enabled: true, revision: 4 },
      pending_sign_requests: [makeRequest()],
    });
    const onUpdateSettings = vi.fn(async (enabled: boolean) => ({
      ...state,
      settings: { enabled, revision: 5 },
    }));
    const onRespondSignRequest = vi.fn(async () => state);
    render(
      <SshAgentSettings
        state={state}
        onUpdateSettings={onUpdateSettings}
        onRespondSignRequest={onRespondSignRequest}
      />,
    );
    const toggle = screen.getByRole("switch", {
      name: "Enable built-in SSH Agent",
    });
    fireEvent.click(toggle);
    const dialog = await screen.findByRole("dialog", {
      name: "Disable built-in SSH Agent?",
    });
    expect(
      within(dialog).getByText(/1 pending signing requests are kept/),
    ).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onUpdateSettings).not.toHaveBeenCalled();

    fireEvent.click(toggle);
    const confirmDialog = await screen.findByRole("dialog", {
      name: "Disable built-in SSH Agent?",
    });
    fireEvent.click(
      within(confirmDialog).getByRole("button", { name: "Disable agent" }),
    );
    await waitFor(() =>
      expect(onUpdateSettings).toHaveBeenCalledWith(false, 4),
    );
    expect(onRespondSignRequest).not.toHaveBeenCalled();
    expect(
      await screen.findByText(
        /1 pending requests can still be resolved or time out/,
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId("ssh-agent-pending-banner")).toBeInTheDocument();
  });

  it("renders a read-only banner and disables every write control", () => {
    render(
      <SshAgentSettings
        state={makeState({
          known_hosts: [makeHost()],
          pending_sign_requests: [makeRequest()],
        })}
      />,
    );
    expect(
      screen.getByText("Managed by host policy · Read-only."),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("switch", { name: "Enable built-in SSH Agent" }),
    ).toBeDisabled();
    expect(screen.getByRole("button", { name: "Edit policy" })).toBeDisabled();

    fireEvent.click(screen.getByRole("tab", { name: /Pending/ }));
    expect(screen.getByRole("button", { name: "Approve once" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Always allow" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Deny" })).toBeDisabled();
  });

  it("validates and submits the generate key modal", async () => {
    const onGenerateKey = vi.fn(async () =>
      makeState({
        keys: [makeKey({ key_id: "k2", label: "New key" })],
      }),
    );
    render(
      <SshAgentSettings
        state={{ ...disabledState, settings: { enabled: true, revision: 1 } }}
        onGenerateKey={onGenerateKey}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Generate key" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Generate managed key",
    });
    expect(
      within(dialog).getByText(/algorithm is fixed to Ed25519/),
    ).toBeInTheDocument();
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Generate key" }),
    );
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Enter a display name.",
    );
    expect(onGenerateKey).not.toHaveBeenCalled();

    fireEvent.change(within(dialog).getByLabelText("Display name"), {
      target: { value: " New key " },
    });
    fireEvent.change(within(dialog).getByLabelText("Comment (optional)"), {
      target: { value: " me@host " },
    });
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Generate key" }),
    );
    await waitFor(() =>
      expect(onGenerateKey).toHaveBeenCalledWith({
        label: "New key",
        comment: "me@host",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Generate managed key" }),
      ).not.toBeInTheDocument(),
    );
    expect(await screen.findByText("New key")).toBeInTheDocument();
    expect(screen.getByText(/Generated key “New key”/)).toBeInTheDocument();
  });

  it("validates and submits the import key modal", async () => {
    const onImportKey = vi.fn(async () =>
      makeState({
        keys: [makeKey({ key_id: "k2", label: "Imported" })],
      }),
    );
    render(
      <SshAgentSettings
        state={{ ...disabledState, settings: { enabled: true, revision: 1 } }}
        onImportKey={onImportKey}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Import key" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Import OpenSSH private key",
    });
    expect(
      within(dialog).queryByRole("button", { name: /sample/i }),
    ).toBeNull();

    fireEvent.click(within(dialog).getByRole("button", { name: "Import key" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Enter a display name.",
    );
    fireEvent.change(within(dialog).getByLabelText("Display name"), {
      target: { value: "Imported" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Import key" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Paste an OpenSSH private key.",
    );
    fireEvent.change(within(dialog).getByLabelText("OpenSSH private key"), {
      target: { value: "not a key" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Import key" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "not a complete OpenSSH private key",
    );
    const encryptedKey = ENCRYPTED_PRIVATE_KEY;
    fireEvent.change(within(dialog).getByLabelText("OpenSSH private key"), {
      target: { value: encryptedKey },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Import key" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "This private key is encrypted; enter its passphrase.",
    );
    fireEvent.change(within(dialog).getByLabelText("Passphrase (optional)"), {
      target: { value: " secret " },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Import key" }));
    await waitFor(() =>
      expect(onImportKey).toHaveBeenCalledWith({
        label: "Imported",
        private_key: encryptedKey,
        passphrase: " secret ",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Import OpenSSH private key" }),
      ).not.toBeInTheDocument(),
    );
    expect(await screen.findByText("Imported")).toBeInTheDocument();
    expect(screen.getByText(/Imported key “Imported”/)).toBeInTheDocument();
  });

  it("edits key policy with validation, quick host add and normalized save", async () => {
    const initial = makeState({ known_hosts: [makeHost()] });
    const onUpdateKey = vi.fn(
      async (input: {
        key_id: string;
        label: string | null;
        policy: SshKeyPolicy;
      }) => ({
        ...initial,
        keys: [
          {
            ...makeKey(),
            label: input.label ?? makeKey().label,
            policy: input.policy,
          },
        ],
      }),
    );
    render(<SshAgentSettings state={initial} onUpdateKey={onUpdateKey} />);
    fireEvent.click(screen.getByRole("button", { name: "Edit policy" }));
    expect(
      screen.getByRole("button", { name: "Collapse" }),
    ).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Max uses"), {
      target: { value: "0" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save policy" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Max uses must be a positive integer.",
    );
    expect(onUpdateKey).not.toHaveBeenCalled();

    fireEvent.change(screen.getByLabelText("Display name"), {
      target: { value: "Updated key" },
    });
    fireEvent.change(screen.getByLabelText("Max uses"), {
      target: { value: "5" },
    });
    fireEvent.click(
      screen.getByRole("radio", { name: /Auto-approve when conditions match/ }),
    );
    fireEvent.click(screen.getByRole("button", { name: "+ github.com" }));
    expect(screen.getByLabelText("Allowed hosts")).toHaveValue("github.com");
    fireEvent.change(screen.getByLabelText("Allowed repositories"), {
      target: { value: "/Users/me/repo/" },
    });
    fireEvent.change(screen.getByLabelText("Allowed sessions"), {
      target: { value: "thread-2, thread-1, thread-2" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save policy" }));
    await waitFor(() =>
      expect(onUpdateKey).toHaveBeenCalledWith({
        key_id: "k1",
        label: "Updated key",
        policy: {
          auto_approve: true,
          allowed_thread_ids: ["thread-1", "thread-2"],
          allowed_repos: ["/Users/me/repo"],
          allowed_hosts: ["github.com"],
          expires_at: null,
          max_uses: 5,
        },
      }),
    );
    expect(await screen.findByText("Updated key")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Edit policy" }),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/Saved the policy for “Updated key”/),
    ).toBeInTheDocument();
  });

  it("cancels delete and otherwise denies referencing requests before deleting", async () => {
    let live = makeState({
      keys: [makeKey()],
      pending_sign_requests: [
        makeRequest({ request_id: "r1", key_id: "k1" }),
        makeRequest({ request_id: "r2", key_id: "k1" }),
      ],
    });
    const calls: string[] = [];
    const onRespondSignRequest = vi.fn(
      async (requestId: string, decision: string) => {
        calls.push(`respond:${requestId}:${decision}`);
        live = {
          ...live,
          pending_sign_requests: live.pending_sign_requests.filter(
            (request) => request.request_id !== requestId,
          ),
        };
        return live;
      },
    );
    const onDeleteKey = vi.fn(async (keyId: string) => {
      calls.push(`delete:${keyId}`);
      live = { ...live, keys: live.keys.filter((key) => key.key_id !== keyId) };
      return live;
    });
    render(
      <SshAgentSettings
        state={live}
        onUpdateKey={vi.fn(async () => live)}
        onDeleteKey={onDeleteKey}
        onRespondSignRequest={onRespondSignRequest}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Edit policy" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete key" }));
    const cancelDialog = await screen.findByRole("dialog", {
      name: "Delete key?",
    });
    expect(
      within(cancelDialog).getByText(
        /2 pending signing requests referencing it will be denied and closed/,
      ),
    ).toBeInTheDocument();
    fireEvent.click(
      within(cancelDialog).getByRole("button", { name: "Cancel" }),
    );
    expect(onDeleteKey).not.toHaveBeenCalled();
    expect(onRespondSignRequest).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Delete key" }));
    const dialog = await screen.findByRole("dialog", { name: "Delete key?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete key" }));
    await waitFor(() =>
      expect(calls).toEqual([
        "respond:r1:deny",
        "respond:r2:deny",
        "delete:k1",
      ]),
    );
    expect(
      await screen.findByText(
        /Deleted key “Work key” and closed 2 pending requests/,
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Work key")).not.toBeInTheDocument();
  });

  it("refuses to delete a referenced key without a respond callback", async () => {
    const onDeleteKey = vi.fn(async () => makeState({ keys: [] }));
    render(
      <SshAgentSettings
        state={makeState({ pending_sign_requests: [makeRequest()] })}
        onUpdateKey={vi.fn(async () => makeState())}
        onDeleteKey={onDeleteKey}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Edit policy" }));
    fireEvent.click(screen.getByRole("button", { name: "Delete key" }));
    const dialog = await screen.findByRole("dialog", { name: "Delete key?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Delete key" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Cannot delete this key while pending requests reference it",
    );
    expect(onDeleteKey).not.toHaveBeenCalled();
  });
});

describe("SshAgentSettings trusted hosts, pending requests and navigation", () => {
  it("adds trusted hosts with duplicate validation and forgets after confirmation", async () => {
    const initial = makeState({
      keys: [],
      known_hosts: [makeHost()],
    });
    const onUpsertKnownHost = vi.fn(async (input) => ({
      ...initial,
      known_hosts: [
        ...initial.known_hosts,
        makeHost({
          fingerprint: "SHA256:gitlab",
          host: input.host || null,
          public_key: input.public_key,
        }),
      ],
    }));
    const onDeleteKnownHost = vi.fn(async (fingerprint: string) => ({
      ...initial,
      known_hosts: initial.known_hosts.filter(
        (host) => host.fingerprint !== fingerprint,
      ),
    }));
    render(
      <SshAgentSettings
        state={initial}
        onUpsertKnownHost={onUpsertKnownHost}
        onDeleteKnownHost={onDeleteKnownHost}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: /Trusted hosts/ }));
    expect(screen.getByText("github.com")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Add trusted host" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Add trusted host key",
    });
    expect(
      within(dialog).queryByRole("button", { name: /sample/i }),
    ).toBeNull();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "Add trusted host" }),
    );
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "Paste a host public key.",
    );
    fireEvent.change(within(dialog).getByLabelText("Host public key"), {
      target: { value: "ssh-dss AAAAB3Nza" },
    });
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Add trusted host" }),
    );
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "That host public key is not valid",
    );
    fireEvent.change(within(dialog).getByLabelText("Host public key"), {
      target: { value: makeHost().public_key },
    });
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Add trusted host" }),
    );
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(
      "That host public key is already trusted (github.com).",
    );
    expect(onUpsertKnownHost).not.toHaveBeenCalled();

    const newKey = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINewHost new@host";
    fireEvent.change(within(dialog).getByLabelText("Host label"), {
      target: { value: "gitlab.com" },
    });
    fireEvent.change(within(dialog).getByLabelText("Host public key"), {
      target: { value: newKey },
    });
    fireEvent.click(
      within(dialog).getByRole("button", { name: "Add trusted host" }),
    );
    await waitFor(() =>
      expect(onUpsertKnownHost).toHaveBeenCalledWith({
        host: "gitlab.com",
        public_key: newKey,
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Add trusted host key" }),
      ).not.toBeInTheDocument(),
    );
    expect(screen.getByTestId("ssh-host-SHA256:gitlab")).toBeInTheDocument();
    expect(screen.getByText(/Trusted host “gitlab.com”/)).toBeInTheDocument();

    const row = screen.getByTestId("ssh-host-SHA256:host");
    fireEvent.click(within(row).getByRole("button", { name: "Forget" }));
    const cancelDialog = await screen.findByRole("dialog", {
      name: "Forget this host key?",
    });
    fireEvent.click(
      within(cancelDialog).getByRole("button", { name: "Cancel" }),
    );
    expect(onDeleteKnownHost).not.toHaveBeenCalled();

    fireEvent.click(within(row).getByRole("button", { name: "Forget" }));
    const forgetDialog = await screen.findByRole("dialog", {
      name: "Forget this host key?",
    });
    fireEvent.click(
      within(forgetDialog).getByRole("button", {
        name: "Forget host",
      }),
    );
    await waitFor(() =>
      expect(onDeleteKnownHost).toHaveBeenCalledWith("SHA256:host"),
    );
    expect(
      await screen.findByText(
        /Forgot host “github.com”\. Future signing requests/,
      ),
    ).toBeInTheDocument();
  });

  it("switches between tabs and renders each empty state", () => {
    render(
      <SshAgentSettings
        state={disabledState}
        onGenerateKey={vi.fn(async () => disabledState)}
        onImportKey={vi.fn(async () => disabledState)}
        onUpsertKnownHost={vi.fn(async () => disabledState)}
      />,
    );
    const tablist = screen.getByRole("tablist", { name: "SSH Agent sections" });
    const keysTab = within(tablist).getByRole("tab", { name: /Managed keys/ });
    const hostsTab = within(tablist).getByRole("tab", {
      name: /Trusted hosts/,
    });
    const pendingTab = within(tablist).getByRole("tab", { name: /Pending/ });
    expect(keysTab).toHaveAttribute("aria-selected", "true");
    expect(hostsTab).toHaveAttribute("aria-selected", "false");
    expect(pendingTab).toHaveAttribute("aria-selected", "false");

    expect(screen.getByText("No managed keys yet")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Generate key" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Import key" }),
    ).toBeInTheDocument();

    fireEvent.click(hostsTab);
    expect(hostsTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("No trusted hosts yet")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Add trusted host" }),
    ).toBeInTheDocument();

    fireEvent.click(pendingTab);
    expect(pendingTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("No pending signing requests")).toBeInTheDocument();
    expect(
      screen.getByText(/denied automatically after 120 seconds/),
    ).toBeInTheDocument();
  });

  it("shows a live countdown derived from created_at + 120s", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-12-19T10:00:00Z"));
    const request = makeRequest({ request_id: "r1", created_at: Date.now() });
    render(
      <SshAgentSettings
        state={makeState({ pending_sign_requests: [request] })}
        onRespondSignRequest={vi.fn(async () => makeState())}
      />,
    );
    expect(screen.getByTestId("ssh-agent-pending-banner")).toHaveTextContent(
      "02:00",
    );
    fireEvent.click(screen.getByRole("button", { name: "Review & approve" }));
    expect(
      screen.getByText("Denies automatically in 02:00"),
    ).toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(1_000);
    });
    expect(
      screen.getByText("Denies automatically in 01:59"),
    ).toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(200_000);
    });
    expect(
      screen.getByText("Denies automatically in 00:00"),
    ).toBeInTheDocument();
  });

  it("marks a key expired while the panel stays open without pending requests", () => {
    const expiresAt = Date.now() + 2_000;
    vi.useFakeTimers();
    const key = makeKey({
      policy: { ...BASE_POLICY, expires_at: expiresAt },
    });
    render(
      <SshAgentSettings
        state={makeState({ keys: [key], pending_sign_requests: [] })}
        onUpdateKey={vi.fn(async () => makeState({ keys: [key] }))}
      />,
    );
    expect(screen.queryByText("Expired")).not.toBeInTheDocument();
    act(() => {
      vi.advanceTimersByTime(2_000);
    });
    expect(screen.getByText("Expired")).toBeInTheDocument();
    expect(
      screen.getByText(/Expired · all signing requests have been denied since/),
    ).toBeInTheDocument();
  });

  it("answers pending requests once or with deny", async () => {
    let live = makeState({
      pending_sign_requests: [
        makeRequest({ request_id: "r1", reason: "unknown_host_key" }),
        makeRequest({
          request_id: "r2",
          reason: "policy_requires_approval",
          host_fingerprint: null,
          host_label: "github.com",
        }),
      ],
    });
    const onRespondSignRequest = vi.fn(
      async (requestId: string, _decision: string) => {
        live = {
          ...live,
          pending_sign_requests: live.pending_sign_requests.filter(
            (request) => request.request_id !== requestId,
          ),
        };
        return live;
      },
    );
    render(
      <SshAgentSettings
        state={live}
        onRespondSignRequest={onRespondSignRequest}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: /Pending/ }));
    expect(screen.getByText("Unknown host key")).toBeInTheDocument();
    expect(screen.getByText("Policy requires approval")).toBeInTheDocument();
    expect(screen.getByText("Target host")).toBeInTheDocument();

    fireEvent.click(
      within(screen.getByTestId("ssh-sign-request-r1")).getByRole("button", {
        name: "Approve once",
      }),
    );
    await waitFor(() =>
      expect(onRespondSignRequest).toHaveBeenCalledWith("r1", "approve_once"),
    );
    expect(
      await screen.findByText(/Approved this signing request once/),
    ).toBeInTheDocument();

    fireEvent.click(
      within(screen.getByTestId("ssh-sign-request-r2")).getByRole("button", {
        name: "Deny",
      }),
    );
    await waitFor(() =>
      expect(onRespondSignRequest).toHaveBeenCalledWith("r2", "deny"),
    );
    expect(
      await screen.findByText(/Denied the signing request/),
    ).toBeInTheDocument();
  });

  it("lists always-allow effects before confirming and then calls approve_always", async () => {
    const key = makeKey({
      policy: {
        ...BASE_POLICY,
        allowed_hosts: ["github.com"],
        allowed_thread_ids: ["other-thread"],
      },
    });
    const request = makeRequest({
      request_id: "r1",
      thread_id: "thread-1",
      key_id: "k1",
      reason: "unknown_host_key",
      host_fingerprint: "SHA256:new-host",
      host_label: "gitlab.com",
    });
    const state = makeState({
      keys: [key],
      known_hosts: [],
      pending_sign_requests: [request],
    });
    const onRespondSignRequest = vi.fn(async () => ({
      ...state,
      pending_sign_requests: [],
    }));
    render(
      <SshAgentSettings
        state={state}
        onRespondSignRequest={onRespondSignRequest}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: /Pending/ }));
    fireEvent.click(screen.getByRole("button", { name: "Always allow" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Always allow this signing request?",
    });
    expect(
      within(dialog).getByText(
        "Trust host key SHA256:new-host and add it to Trusted hosts (no label)",
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText("Turn on “Auto-approve” for key “Work key”"),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        "Add session thread-1 to the key's allowed sessions",
      ),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByText(
        "Add host gitlab.com to the key's allowed hosts",
      ),
    ).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(onRespondSignRequest).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Always allow" }));
    const confirmDialog = await screen.findByRole("dialog", {
      name: "Always allow this signing request?",
    });
    fireEvent.click(
      within(confirmDialog).getByRole("button", {
        name: "Confirm always allow",
      }),
    );
    await waitFor(() =>
      expect(onRespondSignRequest).toHaveBeenCalledWith("r1", "approve_always"),
    );
    expect(
      await screen.findByText(
        /auto-approve is on and the new host key was added to trusted hosts/,
      ),
    ).toBeInTheDocument();
  });

  it("copies public keys and fingerprints and reports clipboard failures", async () => {
    const writeText = vi.fn(async (_text: string) => {});
    installClipboard(writeText);
    const state = makeState({ known_hosts: [makeHost()] });
    render(
      <SshAgentSettings state={state} onUpdateKey={vi.fn(async () => state)} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Copy public key" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(makeKey().public_key),
    );
    expect(
      await screen.findByText("Public key copied to the clipboard."),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Copy fingerprint" }));
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(makeKey().fingerprint),
    );

    installClipboard(
      vi.fn(async () => {
        throw new Error("clipboard denied");
      }),
    );
    fireEvent.click(screen.getByRole("button", { name: "Copy public key" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "clipboard denied",
    );
  });

  it("renders the panel in Simplified Chinese", () => {
    render(
      <I18nProvider language="zh">
        <SshAgentSettings
          state={disabledState}
          onGenerateKey={vi.fn(async () => disabledState)}
          onImportKey={vi.fn(async () => disabledState)}
        />
      </I18nProvider>,
    );
    expect(screen.getByText("内置 SSH Agent")).toBeInTheDocument();
    expect(screen.getByText("已禁用")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /托管密钥/ })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByText("还没有托管密钥")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "生成密钥" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "导入密钥" }),
    ).toBeInTheDocument();
  });

  it("dismisses a nested dialog with Escape while keeping Settings open", async () => {
    const user = userEvent.setup();
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        descriptor={makeHostDescriptor()}
        initialCategory="ssh-agent"
        sshAgentState={disabledState}
        onGenerateSshKey={vi.fn(async () => disabledState)}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Generate key" }));
    expect(
      await screen.findByRole("dialog", { name: "Generate managed key" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Generate managed key" }),
      ).not.toBeInTheDocument(),
    );
    expect(
      screen.getByRole("dialog", { name: "Settings" }),
    ).toBeInTheDocument();
  });
});

describe("SshSignApprovalDialog", () => {
  it("pops a modal for pending signing requests and reports the decision", async () => {
    const onRespond = vi.fn(async () => undefined);
    const { rerender } = render(
      <SshSignApprovalDialog requests={[]} onRespond={onRespond} />,
    );
    expect(screen.queryByText("SSH agent signing request")).toBeNull();
    rerender(
      <SshSignApprovalDialog
        requests={[makeRequest()]}
        onRespond={onRespond}
      />,
    );
    expect(screen.getByText("SSH agent signing request")).toBeInTheDocument();
    expect(screen.getByText("Session: thread-1")).toBeInTheDocument();
    expect(screen.getByTestId("ssh-sign-approval-request")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() =>
      expect(onRespond).toHaveBeenCalledWith("sshsign_1", "deny"),
    );
  });

  it("shows the approval error as an alert and keeps the decision buttons", async () => {
    const onRespond = vi.fn(async () => {
      throw new Error("host rejected the decision");
    });
    render(
      <SshSignApprovalDialog
        requests={[makeRequest()]}
        onRespond={onRespond}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Approve once" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "host rejected the decision",
    );
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Approve once" }),
      ).not.toBeDisabled(),
    );
  });
});
