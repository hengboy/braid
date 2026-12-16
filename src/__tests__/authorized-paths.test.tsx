import type {
  PathPreflightResult,
  QuickPresetDir,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApprovalCard } from "../components/agentic/approval-card";
import { AccessScopeSection } from "../features/thread/AccessScopeSection";
import {
  detectAbsolutePaths,
  localPathVerdict,
} from "../features/thread/authorized-paths";
import { Composer } from "../features/thread/Composer";
import { makeHostDescriptor } from "./host-fixtures";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const threadFixture: Thread = {
  thread_id: "thread-1",
  project_id: "project-1",
  workspace_id: "ws-1",
  title: "Isolation",
  status: "idle",
  provider: "codex",
  provider_session_id: null,
  model: "gpt-5",
  reasoning_effort: null,
  permission_mode: "full_access",
  interaction_mode: "normal",
  queue_held: false,
  last_event_seq: 0,
  updated_at: 1,
  queued_count: 0,
};

function scopeFixture(
  overrides: Partial<SessionAccessScope> = {},
): SessionAccessScope {
  return {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: false,
    policy_epoch: 2,
    grants: [
      {
        grant_id: "grant-1",
        canonical_path: "/Users/me/projects/backend",
        is_directory: true,
        access_mode: "read_only",
        scope: "session",
        source: "pre_grant_panel",
        source_turn_id: null,
        policy_epoch: 1,
        created_at: 1,
        updated_at: 1,
      },
      {
        grant_id: "grant-2",
        canonical_path: "/Users/me/Documents/API-Specs",
        is_directory: true,
        access_mode: "read_write",
        scope: "session",
        source: "user_template",
        source_turn_id: null,
        policy_epoch: 2,
        created_at: 2,
        updated_at: 2,
      },
    ],
    ...overrides,
  };
}

describe("authorized paths", () => {
  it("detects absolute and ~ paths and classifies them locally", () => {
    const tokens = detectAbsolutePaths(
      "请读取 /Users/me/notes/spec.md 和 ~/.ssh/id_ed25519，以及 /Users/me/notes/spec.md",
    );
    expect(tokens).toEqual(["/Users/me/notes/spec.md", "~/.ssh/id_ed25519"]);
    expect(
      localPathVerdict(
        "/Users/me/notes/spec.md",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("ok");
    expect(
      localPathVerdict(
        "~/.ssh/id_ed25519",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("hard_deny");
    expect(
      localPathVerdict(
        "/Users/me/projects/backend/src/main.rs",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(detectAbsolutePaths("see https://host.example/foo/bar now")).toEqual(
      [],
    );
    expect(
      localPathVerdict("~/.braid", scopeFixture().grants, "/Users/me/worktree")
        .verdict,
    ).toBe("hard_deny");
    expect(
      localPathVerdict(
        "~/.braid/tools/x",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("hard_deny");
  });

  it("renders the access scope card with grant toggles, SSH switch and escape hatch", async () => {
    const user = userEvent.setup();
    const onUpdatePathGrantMode = vi.fn();
    const onRevokePathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const onSetIsolationMode = vi.fn();
    render(
      <AccessScopeSection
        scope={scopeFixture()}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
      />,
    );
    expect(screen.getByText("Access Scope")).toBeInTheDocument();
    expect(screen.getByText("Authorized paths (2)")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/backend",
      }),
    );
    expect(onUpdatePathGrantMode).toHaveBeenCalledWith("grant-1", "read_write");

    await user.click(
      screen.getByRole("button", {
        name: "Revoke /Users/me/Documents/API-Specs",
      }),
    );
    expect(onRevokePathGrant).toHaveBeenCalledWith("grant-2");

    await user.click(screen.getByRole("switch", { name: "SSH Agent Access" }));
    expect(onSetSshAgentAccess).toHaveBeenCalledWith(true);

    const escapeButton = screen.getByRole("button", {
      name: /Disable isolation/i,
    });
    await user.click(escapeButton);
    expect(onSetIsolationMode).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: /Confirm disable isolation/i }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("unrestricted_override");
  });

  it("renders graded path and SSH approval cards", async () => {
    const user = userEvent.setup();
    const onRespond = vi.fn();
    const baseApproval = {
      approval_id: "a1",
      thread_id: "thread-1",
      turn_id: "turn-1",
      subagent_id: null,
      status: "pending" as const,
      decision: null,
      resolved_by_client: null,
      created_at: 1,
      resolved_at: null,
    };
    const { rerender } = render(
      <ApprovalCard
        approval={{
          ...baseApproval,
          kind: "path_access",
          request: {
            tool_name: "sandbox",
            command: null,
            payload: {
              path: "/Users/me/Downloads/shared-schemas/order.proto",
              operation: "read",
              reason: "permission denied",
            },
          },
        }}
        onRespond={onRespond}
      />,
    );
    expect(
      screen.getByText("Outside workspace path access"),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Allow directory (read-only)" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas",
      is_directory: true,
      access_mode: "read_only",
      scope: "session",
    });
    onRespond.mockClear();
    await user.click(
      screen.getByRole("button", { name: "Allow this file (read-only)" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas/order.proto",
      is_directory: false,
      access_mode: "read_only",
      scope: "session",
    });
    onRespond.mockClear();
    await user.click(screen.getByRole("button", { name: "Allow read/write" }));
    expect(onRespond).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: "Confirm read/write" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas",
      is_directory: true,
      access_mode: "read_write",
      scope: "session",
    });

    onRespond.mockClear();
    rerender(
      <ApprovalCard
        approval={{
          ...baseApproval,
          approval_id: "a2",
          kind: "ssh_access",
          request: {
            tool_name: null,
            command: 'ssh node4 "tail -n 50 /var/log/error.log"',
            payload: {},
          },
        }}
        onRespond={onRespond}
      />,
    );
    expect(screen.getByText("SSH agent access")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Allow SSH agent for this session" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved");
  });

  it("composer shows grant state, opens the modal and sends confirmed grants", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const onAddPathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const presets: QuickPresetDir[] = [
      {
        preset_id: "documents",
        label: "Documents",
        path: "/Users/me/Documents",
        exists: true,
      },
      {
        preset_id: "desktop",
        label: "Desktop",
        path: "/Users/me/Desktop",
        exists: false,
      },
    ];
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: true,
        is_directory: false,
        rule: "outside_scope",
        reason: null,
      }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={onSubmit}
        accessScope={scopeFixture()}
        quickPresets={presets}
        onAddPathGrant={onAddPathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onPreflightPath={preflight}
      />,
    );
    const grantButton = screen.getByRole("button", {
      name: "Authorized paths",
    });
    expect(grantButton).toHaveTextContent("2");
    expect(
      grantButton.querySelector('[data-icon="folder-unlock"]'),
    ).not.toBeNull();

    await user.click(grantButton);
    const dialog = await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    expect(dialog).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /Desktop/ }));
    expect(onAddPathGrant).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: /^Documents/ }));
    expect(onAddPathGrant).toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Done" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "check /Users/me/notes/spec.md please",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalled());
    expect(
      screen.getByText("Read-only access for this session"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Text only" }));
    expect(
      screen.queryByText("Read-only access for this session"),
    ).not.toBeInTheDocument();
  });
});
