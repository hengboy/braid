import type { SshAgentState, SshSignRequest } from "@braid/protocol-ts";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { SshAgentSettings, SshSignApprovalDialog } from "../features/hosts";

const disabledState: SshAgentState = {
  settings: { enabled: false, revision: 0 },
  keys: [],
  known_hosts: [],
  pending_sign_requests: [],
};

function stateWithKey(): SshAgentState {
  return {
    settings: { enabled: true, revision: 1 },
    keys: [
      {
        key_id: "k1",
        label: "Work key",
        algorithm: "ssh-ed25519",
        public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIWork work@braid",
        fingerprint: "SHA256:work",
        comment: "work@braid",
        policy: {
          auto_approve: false,
          allowed_thread_ids: [],
          allowed_repos: [],
          allowed_hosts: [],
          expires_at: null,
          max_uses: null,
        },
        use_count: 0,
        created_at: 1,
        updated_at: 1,
      },
    ],
    known_hosts: [],
    pending_sign_requests: [],
  };
}

const pendingRequest: SshSignRequest = {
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
  data_sha256: "abcdef0123456789",
  created_at: 1,
};

describe("SshAgentSettings", () => {
  it("toggles the host switch with its revision", async () => {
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
    fireEvent.click(screen.getByRole("button", { name: "Enable SSH agent" }));
    await waitFor(() => expect(onUpdateSettings).toHaveBeenCalledWith(true, 0));
    expect(await screen.findByText("Status: Enabled")).toBeInTheDocument();
  });

  it("generates, edits policy, deletes keys and manages trusted hosts", async () => {
    const generated = stateWithKey();
    const onGenerateKey = vi.fn(async () => generated);
    const onUpdateKey = vi.fn(async (input) => {
      const state = stateWithKey();
      state.keys[0].policy = input.policy;
      return state;
    });
    const onDeleteKey = vi.fn(async () => disabledState);
    const onUpsertKnownHost = vi.fn(async () => ({
      ...disabledState,
      known_hosts: [
        {
          fingerprint: "SHA256:host",
          host: "github.com",
          algorithm: "ssh-ed25519",
          public_key: "ssh-ed25519 AAAA host",
          created_at: 1,
          updated_at: 1,
        },
      ],
    }));
    const onDeleteKnownHost = vi.fn(async () => disabledState);
    render(
      <SshAgentSettings
        state={disabledState}
        onGenerateKey={onGenerateKey}
        onUpdateKey={onUpdateKey}
        onDeleteKey={onDeleteKey}
        onUpsertKnownHost={onUpsertKnownHost}
        onDeleteKnownHost={onDeleteKnownHost}
      />,
    );
    fireEvent.change(screen.getByLabelText("New key label"), {
      target: { value: "Work key" },
    });
    fireEvent.change(screen.getByLabelText("New key comment"), {
      target: { value: "work@braid" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Generate key" }));
    await waitFor(() =>
      expect(onGenerateKey).toHaveBeenCalledWith({
        label: "Work key",
        comment: "work@braid",
      }),
    );
    expect(await screen.findByText("Work key")).toBeInTheDocument();
    expect(screen.getByText("SHA256:work")).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Auto-approve matching requests"));
    fireEvent.change(screen.getByLabelText("Allowed hosts"), {
      target: { value: "github.com" },
    });
    fireEvent.change(screen.getByLabelText("Max uses"), {
      target: { value: "5" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save policy" }));
    await waitFor(() =>
      expect(onUpdateKey).toHaveBeenCalledWith(
        expect.objectContaining({
          key_id: "k1",
          policy: expect.objectContaining({
            auto_approve: true,
            allowed_hosts: ["github.com"],
            max_uses: 5,
          }),
        }),
      ),
    );

    fireEvent.change(screen.getByLabelText("Host label"), {
      target: { value: "github.com" },
    });
    fireEvent.change(screen.getByLabelText("Host public key"), {
      target: { value: "ssh-ed25519 AAAA host" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Trust host key" }));
    await waitFor(() =>
      expect(onUpsertKnownHost).toHaveBeenCalledWith({
        host: "github.com",
        public_key: "ssh-ed25519 AAAA host",
      }),
    );
    expect(await screen.findByText("github.com")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Forget" }));
    await waitFor(() =>
      expect(onDeleteKnownHost).toHaveBeenCalledWith("SHA256:host"),
    );
  });

  it("renders pending requests and forwards approve/deny decisions", async () => {
    const onRespondSignRequest = vi.fn(async () => disabledState);
    render(
      <SshAgentSettings
        state={{ ...disabledState, pending_sign_requests: [pendingRequest] }}
        onRespondSignRequest={onRespondSignRequest}
      />,
    );
    expect(
      screen.getByText(
        "Unknown host key — confirm the fingerprint before trusting it.",
      ),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Always allow" }));
    await waitFor(() =>
      expect(onRespondSignRequest).toHaveBeenCalledWith(
        "sshsign_1",
        "approve_always",
      ),
    );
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
        requests={[pendingRequest]}
        onRespond={onRespond}
      />,
    );
    expect(screen.getByText("SSH agent signing request")).toBeInTheDocument();
    expect(screen.getByText("Session: thread-1")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() =>
      expect(onRespond).toHaveBeenCalledWith("sshsign_1", "deny"),
    );
  });
});
