import type {
  PathPreflightResult,
  QuickPresetDir,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApprovalCard } from "../components/agentic/approval-card";
import { AccessScopeSection } from "../features/thread/AccessScopeSection";
import {
  detectAbsolutePaths,
  localPathVerdict,
  verdictFromPreflight,
} from "../features/thread/authorized-paths";
import { AuthorizedPathsModal } from "../features/thread/authorized-paths-modal";
import { Composer } from "../features/thread/Composer";
import {
  normalizeSessionCapabilities,
  scopeSessionCapabilities,
} from "../features/thread/sessionCapabilities";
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
    capabilities: [],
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
    ).toBe("grantable");
    expect(
      localPathVerdict(
        "~/.ssh/id_ed25519",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("blocked");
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
      detectAbsolutePaths(
        "use /skill:worker and /command:review on /Users/me/notes/spec.md",
      ),
    ).toEqual(["/Users/me/notes/spec.md"]);
    expect(
      localPathVerdict("~/.braid", scopeFixture().grants, "/Users/me/worktree")
        .verdict,
    ).toBe("blocked");
    expect(
      localPathVerdict(
        "~/.braid/tools/x",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("blocked");
  });

  it("maps new and legacy preflight rules onto the three verdicts", () => {
    const base = {
      requested_path: "/Users/me/notes/spec.md",
      canonical_path: "/Users/me/notes/spec.md",
      is_directory: false,
      reason: null,
    };
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "grantable" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("grantable");
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "already_covered" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("already");
    expect(
      verdictFromPreflight(
        { ...base, allowed: false, rule: "blocked", reason: "no" },
        "/Users/me/notes/spec.md",
      ),
    ).toEqual({
      canonical: "/Users/me/notes/spec.md",
      verdict: "blocked",
      reason: "no",
    });
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "outside_scope" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("grantable");
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "granted" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("already");
    expect(
      verdictFromPreflight(
        { ...base, allowed: false, rule: "hard_deny", reason: "blocked" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("blocked");
  });

  it("renders the compact access scope tabs, path rows, capability rows and escape hatch menu", async () => {
    const user = userEvent.setup();
    const onOpenAuthorizedPaths = vi.fn();
    const onUpdatePathGrantMode = vi.fn();
    const onRevokePathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const onSetCapability = vi.fn();
    const onSetIsolationMode = vi.fn();
    const { rerender } = render(
      <AccessScopeSection
        scope={scopeFixture()}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetCapability={onSetCapability}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Access Scope")).toBeInTheDocument();
    expect(screen.getByTestId("access-scope-source-status")).toHaveTextContent(
      "This session only",
    );
    expect(screen.getByText("Current session workspace")).toBeInTheDocument();
    expect(screen.getByText("RW · inherent")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Other sessions, $HOME and ~/.braid core state are blocked.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Authorized Paths (2)")).toBeInTheDocument();
    expect(screen.getByText("Session Capabilities (0/10)")).toBeInTheDocument();
    expect(
      screen.getByRole("tab", { name: "Authorized Paths (2)" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      screen.getByRole("tab", { name: "Session Capabilities (0/10)" }),
    ).toHaveAttribute("aria-selected", "false");
    expect(screen.getByTestId("access-scope-tab-body").className).toContain(
      "h-40",
    );
    expect(screen.getByTestId("access-scope-tab-body").className).toContain(
      "overflow-y-auto",
    );
    expect(screen.queryByText("Signing & Keys")).not.toBeInTheDocument();

    const rows = screen.getAllByTestId("access-scope-path-row");
    expect(rows).toHaveLength(2);
    const pathText = within(rows[0]).getByTitle("/Users/me/projects/backend");
    expect(pathText).toHaveAttribute("dir", "rtl");
    expect(pathText.style.direction).toBe("rtl");
    expect(pathText.style.textAlign).toBe("left");
    expect(pathText).toHaveTextContent("~/projects/backend");
    expect(
      within(rows[0]).getByText("Directory · pre grant panel"),
    ).toBeInTheDocument();
    expect(
      within(rows[1]).getByText("Directory · user template"),
    ).toBeInTheDocument();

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

    await user.click(screen.getByRole("button", { name: "Manage" }));
    expect(onOpenAuthorizedPaths).toHaveBeenCalled();

    await user.click(
      screen.getByRole("tab", { name: "Session Capabilities (0/10)" }),
    );
    expect(screen.getByText("Signing & Keys")).toBeInTheDocument();
    expect(screen.getByText("Private keys stay blocked")).toBeInTheDocument();
    for (const label of [
      "Terminal Access",
      "Containers & Docker",
      "Browser Access",
      "Git & GitHub CLI",
      "Development Tools",
      "Desktop Interaction",
      "App Automation",
      "Cloud CLI Credentials",
      "Global Installs",
    ]) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }
    expect(screen.getAllByText("High risk")).toHaveLength(3);
    expect(screen.getAllByTestId(/^access-scope-capability-/)).toHaveLength(10);
    const sshDescription = within(
      screen.getByTestId("access-scope-capability-signing"),
    ).getByTitle("Off: SSH and GPG agent signing are unavailable.");
    expect(sshDescription).toBeInTheDocument();
    for (const id of [
      "signing",
      "terminal",
      "docker",
      "browser",
      "git",
      "dev_tools",
      "desktop",
      "automation",
      "cloud",
      "global_install",
    ]) {
      expect(
        within(screen.getByTestId(`access-scope-capability-${id}`)).getByRole(
          "switch",
        ),
      ).toBeInTheDocument();
    }
    for (const id of ["automation", "cloud", "global_install"]) {
      expect(screen.getByTestId(`access-scope-risk-${id}`)).toHaveTextContent(
        "High risk",
      );
    }

    await user.click(screen.getByRole("switch", { name: "Signing & Keys" }));
    expect(onSetSshAgentAccess).toHaveBeenCalledWith(true);

    await user.click(
      screen.getByRole("switch", { name: "Containers & Docker" }),
    );
    expect(onSetCapability).toHaveBeenCalledWith("docker", true);

    expect(
      screen.queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "More actions" }));
    const escapeButton = screen.getByRole("button", {
      name: /Disable isolation/i,
    });
    await user.click(escapeButton);
    expect(onSetIsolationMode).not.toHaveBeenCalled();
    expect(
      screen.getByRole("button", { name: /Confirm disable isolation/i }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.queryByRole("button", { name: /Confirm disable isolation/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Disable isolation/i }),
    ).toBeInTheDocument();
    expect(onSetIsolationMode).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: /Disable isolation/i }),
    );
    await user.click(
      screen.getByRole("button", { name: /Confirm disable isolation/i }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("unrestricted_override");

    rerender(
      <AccessScopeSection
        scope={scopeFixture({ isolation_mode: "unrestricted_override" })}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Unrestricted")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Full host filesystem access, including $HOME and other sessions.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "More actions" }));
    await user.click(
      screen.getByRole("button", { name: /Restore workspace isolation/i }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("strict");
  });

  it("renders the empty authorized paths state and hides the escape hatch menu without a handler", async () => {
    const user = userEvent.setup();
    const onOpenAuthorizedPaths = vi.fn();
    render(
      <AccessScopeSection
        scope={scopeFixture({ grants: [], ssh_agent_access: false })}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Authorized Paths (0)")).toBeInTheDocument();
    expect(
      screen.getByText("Restricted to this session workspace only."),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "+ Add paths" }));
    expect(onOpenAuthorizedPaths).toHaveBeenCalled();
    expect(
      screen.queryByRole("button", { name: "More actions" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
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

  it("composer opens the click-toggled popover, switches tabs and sends only confirmed grants", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const onAddPathGrant = vi.fn();
    const onUpdatePathGrantMode = vi.fn();
    const onRevokePathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const onSetIsolationMode = vi.fn();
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
        rule: "grantable",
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
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onPreflightPath={preflight}
      />,
    );
    const grantButton = screen.getByRole("button", { name: "Access Scope" });
    expect(grantButton).toHaveTextContent("2");
    expect(grantButton).toHaveAttribute("aria-haspopup", "dialog");
    expect(grantButton).toHaveAttribute("aria-expanded", "false");
    expect(grantButton.querySelector('[data-icon="shield"]')).not.toBeNull();
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();

    await user.click(grantButton);
    expect(grantButton).toHaveAttribute("aria-expanded", "true");
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(popover).toHaveAttribute("role", "dialog");
    expect(popover.className).toContain("w-[360px]");
    expect(popover.className).not.toContain("max-h-[70vh]");
    expect(within(popover).getByText("Access Scope")).toBeInTheDocument();
    expect(
      within(popover).getByText("Current session workspace"),
    ).toBeInTheDocument();
    expect(within(popover).getByText("RW · inherent")).toBeInTheDocument();
    expect(
      within(popover).getByText("Authorized Paths (2)"),
    ).toBeInTheDocument();
    expect(
      within(popover).getByText("Session Capabilities (0/10)"),
    ).toBeInTheDocument();
    expect(
      within(popover).queryByText("Signing & Keys"),
    ).not.toBeInTheDocument();

    await user.click(
      within(popover).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/backend",
      }),
    );
    expect(onUpdatePathGrantMode).toHaveBeenCalledWith("grant-1", "read_write");

    await user.click(
      within(popover).getByRole("button", {
        name: "Revoke /Users/me/Documents/API-Specs",
      }),
    );
    expect(onRevokePathGrant).toHaveBeenCalledWith("grant-2");

    await user.click(
      within(popover).getByRole("tab", { name: "Session Capabilities (0/10)" }),
    );
    expect(within(popover).getByText("Signing & Keys")).toBeInTheDocument();
    expect(
      within(popover).getByText("Private keys stay blocked"),
    ).toBeInTheDocument();
    await user.click(
      within(popover).getByRole("switch", { name: "Signing & Keys" }),
    );
    expect(onSetSshAgentAccess).toHaveBeenCalledWith(true);

    expect(
      within(popover).queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
    await user.click(
      within(popover).getByRole("button", { name: "More actions" }),
    );
    expect(
      within(popover).getByRole("button", { name: /Disable isolation/i }),
    ).toBeInTheDocument();

    await user.click(within(popover).getByRole("button", { name: "Manage" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    expect(dialog).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: /^DesktopUnavailable/ }),
    );
    expect(onAddPathGrant).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: /^Documents/ }));
    expect(onAddPathGrant).toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Done" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "check /Users/me/notes/spec.md please",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalled());
    const allowButton = await screen.findByRole("button", { name: "Allow RO" });
    expect(
      screen.queryByText("Read-only access for this session"),
    ).not.toBeInTheDocument();
    await user.click(allowButton);
    expect(
      screen.getByText("Read-only access for this session"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        confirmedPathGrants: [
          {
            path: "/Users/me/notes/spec.md",
            access_mode: "read_only",
            scope: "session",
          },
        ],
      }),
    );
  });

  it("composer shows the unrestricted access scope state and restores isolation from the menu", async () => {
    const user = userEvent.setup();
    const onSetIsolationMode = vi.fn();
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
        onSubmit={vi.fn()}
        accessScope={scopeFixture({
          isolation_mode: "unrestricted_override",
          grants: [],
        })}
        onSetIsolationMode={onSetIsolationMode}
      />,
    );
    const trigger = screen.getByRole("button", { name: "Access Scope" });
    expect(trigger.querySelector('[data-icon="shield-alert"]')).not.toBeNull();
    expect(trigger.querySelector('[data-icon="shield"]')).toBeNull();
    expect(trigger.textContent?.trim()).toBe("");

    await user.click(trigger);
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(within(popover).getByText("Unrestricted")).toBeInTheDocument();
    await user.click(
      within(popover).getByRole("button", { name: "More actions" }),
    );
    await user.click(
      within(popover).getByRole("button", {
        name: /Restore workspace isolation/i,
      }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("strict");
  });

  it("composer hides the escape hatch menu when no isolation handler is supplied", async () => {
    const user = userEvent.setup();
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
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).queryByRole("button", { name: "More actions" }),
    ).not.toBeInTheDocument();
    expect(
      within(popover).queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
  });

  it("never submits or offers a grant while host preflight is pending", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const preflight = vi.fn(
      (_path: string) =>
        new Promise<PathPreflightResult>(() => {
          // Never resolves before the operator sends.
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
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "read /Users/me/notes/spec.md",
    );
    expect(screen.getByText("Checking host policy…")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit.mock.calls[0]?.[0]).not.toHaveProperty(
      "confirmedPathGrants",
    );
  });

  it("shows blocked paths without an Allow RO control", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "Credential stores and private keys are permanently blocked.",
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
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "read /opt/secret/file",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalled());
    expect(screen.getByText("Blocked by host policy")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("does not preflight extension tokens as filesystem paths", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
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
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "use /skill:worker and /command:review",
    );
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(preflight).not.toHaveBeenCalled();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("keeps modal Add disabled while custom path preflight is pending and blocked", async () => {
    const user = userEvent.setup();
    const onAddPathGrant = vi.fn();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> =>
        path.includes("allowed")
          ? {
              requested_path: path,
              canonical_path: path,
              allowed: true,
              is_directory: true,
              rule: "grantable",
              reason: null,
            }
          : {
              requested_path: path,
              canonical_path: null,
              allowed: false,
              is_directory: false,
              rule: "blocked",
              reason: "blocked path",
            },
    );
    render(
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[]}
        sshAgentAccess={false}
        workspaceRoot={null}
        onAddPathGrant={onAddPathGrant}
        onPreflightPath={preflight}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Custom path" });
    await user.type(input, "/Users/me/allowed");
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
    expect(screen.getByText("Checking path…")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Add" })).toBeEnabled(),
    );
    await user.click(screen.getByRole("button", { name: "Add" }));
    expect(onAddPathGrant).toHaveBeenCalledWith(
      "/Users/me/allowed",
      "read_only",
      "pre_grant_panel",
    );

    await user.type(input, "/Users/me/blocked");
    await screen.findByText("Blocked by host policy: blocked path");
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
  });
});

describe("session capability normalization", () => {
  it("maps legacy capability ids onto the new ids in canonical order", () => {
    expect(
      normalizeSessionCapabilities([
        "dev_caches",
        "unknown",
        "ssh_agent",
        "terminal",
      ]),
    ).toEqual(["signing", "terminal", "dev_tools"]);
    expect(
      scopeSessionCapabilities({
        capabilities: ["dev_caches"],
        ssh_agent_access: true,
      }),
    ).toEqual(["signing", "dev_tools"]);
  });

  it("renders legacy capability scopes against the new capability rows", async () => {
    const user = userEvent.setup();
    render(
      <AccessScopeSection
        scope={scopeFixture({ capabilities: ["ssh_agent", "dev_caches"] })}
      />,
    );
    await user.click(
      screen.getByRole("tab", { name: "Session Capabilities (2/10)" }),
    );
    expect(
      screen.getByRole("switch", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByRole("switch", { name: "Development Tools" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("modal derives signing from the legacy flag and shows risk badges", async () => {
    const user = userEvent.setup();
    const onSetCapability = vi.fn();
    render(
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[]}
        sshAgentAccess
        workspaceRoot={null}
        onSetCapability={onSetCapability}
      />,
    );
    expect(
      screen.getByRole("button", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("Private keys blocked")).toBeInTheDocument();
    expect(screen.getAllByText("High risk")).toHaveLength(3);
    await user.click(screen.getByRole("button", { name: "Signing & Keys" }));
    expect(onSetCapability).toHaveBeenCalledWith("signing", false);
  });
});
