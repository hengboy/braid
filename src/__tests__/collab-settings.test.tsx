import type {
  CollabPermissionPolicy,
  CollabPolicy,
  CollabPolicyUpdateParams,
  CollabRoleListParams,
  CollabRolePreviewPromptParams,
  CollabRoleProfile,
  CollabRoleResetParams,
  CollabRoleUpsertParams,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { I18nProvider } from "../lib/i18n";
import {
  createFakeClient,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  providerSummary,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

function makeRole(
  overrides: Partial<CollabRoleProfile> = {},
): CollabRoleProfile {
  return {
    role_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "Scout the codebase.",
    prompt_source: "builtin",
    inherited_from: "builtin",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function builtinRoles(): CollabRoleProfile[] {
  return [
    makeRole(),
    makeRole({
      role_id: "implementer",
      display_name: "Implementer",
      permission_policy: "auto_write",
      system_prompt: "Implement the change.",
    }),
    makeRole({
      role_id: "reviewer",
      display_name: "Reviewer",
      permission_policy: "read_only",
      prefer_heterogeneous: true,
      system_prompt: "Review the change.",
    }),
  ];
}

function scopedRoles(layer: string): CollabRoleProfile[] {
  return builtinRoles().map((role) => ({
    ...role,
    prompt_source: layer,
    inherited_from: layer,
    updated_at: layer === "builtin" ? 1 : 2,
  }));
}

function providerList() {
  return [providerSummary("codex"), providerSummary("claude")];
}

function makeRpc() {
  const rpc = {
    collabRoleList: vi.fn(async (params: CollabRoleListParams = {}) => {
      if (params.thread_id) {
        return { roles: scopedRoles("thread") };
      }
      if (params.project_id) {
        return { roles: scopedRoles("project") };
      }
      return { roles: scopedRoles("builtin") };
    }),
    collabRoleUpsert: vi.fn(async ({ input }: CollabRoleUpsertParams) => ({
      role: makeRole({
        role_id: input.role_id,
        display_name: input.display_name ?? input.role_id,
        builtin: ["scout", "implementer", "reviewer"].includes(input.role_id),
        provider: input.provider ?? "codex",
        model: input.model ?? "codex-model-1",
        reasoning_effort: input.reasoning_effort ?? null,
        permission_policy:
          (input.permission_policy as CollabPermissionPolicy | null) ??
          "read_only",
        prefer_heterogeneous: input.prefer_heterogeneous ?? false,
        system_prompt: input.system_prompt ?? "",
        prompt_source: input.scope_kind,
        inherited_from: input.scope_kind,
        updated_at: 3,
      }),
    })),
    collabRoleReset: vi.fn(async (_params: CollabRoleResetParams) => ({
      roles: scopedRoles("builtin"),
    })),
    collabRoleDelete: vi.fn(async () => ({
      role_id: "docs",
      deleted: true,
      deleted_count: 1,
    })),
    collabRolePreviewPrompt: vi.fn(
      async ({ role_id }: CollabRolePreviewPromptParams) => ({
        role_id,
        prompt_source: "builtin",
        effective_role_prompt: "Scout the codebase.",
        host_guardrails: "Immutable host guardrails.",
        composed_prompt:
          "[Braid Host Guardrails]\nImmutable host guardrails.\n\n[Role System Prompt]\nScout the codebase.\n\n[Task Packet]\nGoal: preview",
      }),
    ),
    collabPolicyUpdate: vi.fn(
      async ({
        thread_id,
        max_concurrency,
        auto_merge_if_clean,
        review_rounds_limit,
        auto_feedback_to_lead,
      }: CollabPolicyUpdateParams) => ({
        thread_id,
        policy: {
          max_concurrency: max_concurrency ?? 4,
          auto_merge_if_clean: auto_merge_if_clean ?? false,
          review_rounds_used: 1,
          review_rounds_limit: review_rounds_limit ?? 2,
          auto_feedback_to_lead: auto_feedback_to_lead ?? true,
        } satisfies CollabPolicy,
      }),
    ),
  };
  return rpc;
}

function threadPolicy(): CollabPolicy {
  return {
    max_concurrency: 4,
    auto_merge_if_clean: false,
    review_rounds_used: 1,
    review_rounds_limit: 2,
    auto_feedback_to_lead: true,
  };
}

function renderSettings(
  props: Partial<Parameters<typeof HostSettingsDialog>[0]> = {},
) {
  const rpc = props.collabRpc ?? makeRpc();
  const view = render(
    <I18nProvider language="en">
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="collaboration"
        initialCollabScope="global"
        availableProviders={providerList()}
        collabProjectId="proj-1"
        collabThreadId="thread-1"
        collabPolicy={threadPolicy()}
        {...props}
        collabRpc={rpc}
      />
    </I18nProvider>,
  );
  return { ...view, rpc };
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("Settings Collaboration panel", () => {
  it("loads and renders the three built-in roles with inheritance metadata", async () => {
    renderSettings();

    expect(
      await screen.findByRole("heading", { level: 2, name: "Collaboration" }),
    ).toBeInTheDocument();
    expect(await screen.findByTestId("collab-role-scout")).toBeInTheDocument();
    expect(screen.getByTestId("collab-role-implementer")).toBeInTheDocument();
    expect(screen.getByTestId("collab-role-reviewer")).toBeInTheDocument();
    expect(screen.getByTestId("collab-inheritance-chain")).toHaveTextContent(
      "builtin <- global <- project <- thread",
    );
    const scout = screen.getByTestId("collab-role-scout");
    expect(
      within(scout).getByTestId("collab-role-inherited-from-scout"),
    ).toHaveTextContent("inherited_from: builtin");
    expect(
      within(scout).getByTestId("collab-role-prompt-source-scout"),
    ).toHaveTextContent("prompt_source: builtin");
    expect(within(scout).queryByRole("button", { name: "Delete" })).toBeNull();
  });

  it("switches between global, project and thread scopes", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings();
    await screen.findByTestId("collab-role-scout");

    const globalButton = screen.getByRole("button", {
      name: "Global Defaults",
    });
    const projectButton = screen.getByRole("button", { name: "Project" });
    const threadButton = screen.getByRole("button", {
      name: "Current Thread",
    });
    expect(globalButton).toHaveAttribute("aria-pressed", "true");
    expect(rpc.collabRoleList).toHaveBeenCalledWith({});

    await user.click(projectButton);
    await waitFor(() =>
      expect(rpc.collabRoleList).toHaveBeenLastCalledWith({
        project_id: "proj-1",
      }),
    );
    expect(projectButton).toHaveAttribute("aria-pressed", "true");
    const projectScout = await screen.findByTestId("collab-role-scout");
    expect(
      within(projectScout).getByTestId("collab-role-inherited-from-scout"),
    ).toHaveTextContent("inherited_from: project");
    expect(screen.queryByTestId("collab-policy-section")).toBeNull();

    await user.click(threadButton);
    await waitFor(() =>
      expect(rpc.collabRoleList).toHaveBeenLastCalledWith({
        project_id: "proj-1",
        thread_id: "thread-1",
      }),
    );
    expect(await screen.findByTestId("collab-policy-section")).toBeVisible();

    await user.click(globalButton);
    await waitFor(() =>
      expect(rpc.collabRoleList).toHaveBeenLastCalledWith({}),
    );
    expect(screen.queryByTestId("collab-policy-section")).toBeNull();
  });

  it("edits provider, model, reasoning effort and prompt through collabRoleUpsert", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings();
    const scout = await screen.findByTestId("collab-role-scout");

    await user.selectOptions(within(scout).getByLabelText("Provider"), "codex");
    const model = within(scout).getByLabelText("Model");
    expect(model).toHaveValue("codex-model-1");
    await user.selectOptions(model, "codex-model-1");
    await user.selectOptions(
      within(scout).getByLabelText("Reasoning effort"),
      "xhigh",
    );
    await user.selectOptions(
      within(scout).getByLabelText("Permission policy"),
      "isolated_write",
    );
    await user.click(
      within(scout).getByRole("switch", { name: "prefer_heterogeneous" }),
    );
    const prompt = within(scout).getByLabelText("System prompt");
    await user.clear(prompt);
    await user.type(prompt, "Inspect the auth flow.");
    await user.click(within(scout).getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(rpc.collabRoleUpsert).toHaveBeenCalledWith({
        input: expect.objectContaining({
          scope_kind: "global",
          scope_id: null,
          role_id: "scout",
          provider: "codex",
          model: "codex-model-1",
          reasoning_effort: "xhigh",
          permission_policy: "isolated_write",
          prefer_heterogeneous: true,
          system_prompt: "Inspect the auth flow.",
        }),
      }),
    );
    expect(await within(scout).findByText("Role saved.")).toBeInTheDocument();
  });

  it("previews the three-section composed prompt in a Dialog", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings();
    const scout = await screen.findByTestId("collab-role-scout");

    await user.click(
      within(scout).getByRole("button", {
        name: "Preview effective prompt",
      }),
    );

    await waitFor(() =>
      expect(rpc.collabRolePreviewPrompt).toHaveBeenCalledWith({
        project_id: null,
        thread_id: null,
        role_id: "scout",
        system_prompt_override: "Scout the codebase.",
        permission_policy_override: "read_only",
      }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Effective prompt preview",
    });
    const composed = within(dialog).getByTestId("collab-composed-prompt");
    expect(composed).toHaveTextContent("[Braid Host Guardrails]");
    expect(composed).toHaveTextContent("[Role System Prompt]");
    expect(composed).toHaveTextContent("[Task Packet]");
    expect(composed).toHaveTextContent("Scout the codebase.");
  });

  it("resets a built-in role through collabRoleReset", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings();
    const scout = await screen.findByTestId("collab-role-scout");

    await user.click(within(scout).getByRole("button", { name: "Reset" }));

    await waitFor(() =>
      expect(rpc.collabRoleReset).toHaveBeenCalledWith({
        scope_kind: "global",
        scope_id: null,
        role_id: "scout",
      }),
    );
    expect(
      await within(scout).findByText("Role reset to default."),
    ).toBeInTheDocument();
  });

  it("creates a custom role and deletes it afterwards", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings();
    await screen.findByTestId("collab-role-scout");

    await user.click(screen.getByRole("button", { name: "+ Custom role" }));
    const dialog = await screen.findByRole("dialog", {
      name: "New custom role",
    });
    await user.type(within(dialog).getByLabelText("role_id"), "docs");
    await user.type(within(dialog).getByLabelText("display_name"), "Docs");
    await user.selectOptions(
      within(dialog).getByLabelText("provider"),
      "claude",
    );
    await user.selectOptions(
      within(dialog).getByLabelText("reasoning_effort"),
      "high",
    );
    await user.type(
      within(dialog).getByLabelText("system_prompt"),
      "Write the docs.",
    );
    await user.click(
      within(dialog).getByRole("button", { name: "Create role" }),
    );

    await waitFor(() =>
      expect(rpc.collabRoleUpsert).toHaveBeenCalledWith({
        input: expect.objectContaining({
          scope_kind: "global",
          scope_id: null,
          role_id: "docs",
          display_name: "Docs",
          provider: "claude",
          model: "claude-model-1",
          reasoning_effort: "high",
          permission_policy: "read_only",
          system_prompt: "Write the docs.",
        }),
      }),
    );
    const customCard = await screen.findByTestId("collab-role-docs");
    await user.click(
      within(customCard).getByRole("button", { name: "Delete" }),
    );
    await waitFor(() =>
      expect(rpc.collabRoleDelete).toHaveBeenCalledWith({
        scope_kind: "global",
        scope_id: null,
        role_id: "docs",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByTestId("collab-role-docs")).toBeNull(),
    );
  });

  it("updates the current thread collaboration policy from thread scope", async () => {
    const user = userEvent.setup();
    const { rpc } = renderSettings({ initialCollabScope: "thread" });
    const policySection = await screen.findByTestId("collab-policy-section");

    const maxConcurrency =
      within(policySection).getByLabelText("max_concurrency");
    await user.clear(maxConcurrency);
    await user.type(maxConcurrency, "8");
    const roundsLimit = within(policySection).getByLabelText(
      "review_rounds_limit",
    );
    await user.clear(roundsLimit);
    await user.type(roundsLimit, "5");
    await user.click(
      within(policySection).getByRole("switch", {
        name: "auto_merge_if_clean",
      }),
    );
    await user.click(
      within(policySection).getByRole("button", { name: "Save policy" }),
    );

    await waitFor(() =>
      expect(rpc.collabPolicyUpdate).toHaveBeenCalledWith({
        thread_id: "thread-1",
        max_concurrency: 8,
        auto_merge_if_clean: true,
        review_rounds_limit: 5,
        auto_feedback_to_lead: true,
      }),
    );
    expect(
      await within(policySection).findByText("Collaboration policy saved."),
    ).toBeInTheDocument();
  });

  it("opens Settings → Collaboration on thread scope from the thread actions menu", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    const listRoles = vi.fn(async (params: CollabRoleListParams = {}) => {
      if (params.thread_id) {
        return { roles: scopedRoles("thread") };
      }
      return { roles: scopedRoles("builtin") };
    });
    (
      client as unknown as {
        collabRoleList: (params?: CollabRoleListParams) => Promise<{
          roles: CollabRoleProfile[];
        }>;
      }
    ).collabRoleList = listRoles;
    seedThread(client, {}, { turns: [] });
    renderApp(client);
    await openThread("Auth refactor");

    const workspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    );
    await user.click(
      await screen.findByRole("menuitem", { name: "Collaboration roles…" }),
    );

    expect(
      await screen.findByRole("heading", { level: 2, name: "Collaboration" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Current Thread" }),
    ).toHaveAttribute("aria-pressed", "true");
    await waitFor(() =>
      expect(listRoles).toHaveBeenCalledWith({
        project_id: "proj-1",
        thread_id: "thread-1",
      }),
    );
  });
});
