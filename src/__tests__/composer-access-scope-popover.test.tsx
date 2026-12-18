import type {
  HostAccessScopeDefaults,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AccessScopeSection,
  defaultGrantsToSessionGrants,
  defaultsEqualScope,
  type SetAccessScopeDefaultInput,
} from "../features/thread/AccessScopeSection";
import { Composer, type ComposerDraft } from "../features/thread/Composer";
import {
  ThreadWorkspace,
  type ThreadWorkspaceProps,
} from "../features/thread/ThreadWorkspace";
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

const projectFixture = {
  project_id: "project-1",
  name: "Demo",
  root_path: "/Users/me/demo",
  default_branch: "main",
  created_at: 1,
  updated_at: 1,
};

function defaultsFixture(
  overrides: Partial<HostAccessScopeDefaults> = {},
): HostAccessScopeDefaults {
  return {
    grants: [
      {
        canonical_path: "/Users/me/data",
        is_directory: true,
        access_mode: "read_only",
      },
    ],
    capabilities: ["git"],
    revision: 4,
    locked: false,
    ...overrides,
  };
}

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

function matchingScope(
  defaults: HostAccessScopeDefaults = defaultsFixture(),
): SessionAccessScope {
  return {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: defaults.capabilities.includes("signing"),
    capabilities: [...defaults.capabilities],
    policy_epoch: 1,
    grants: defaults.grants.map((grant) => ({
      grant_id: grant.canonical_path,
      canonical_path: grant.canonical_path,
      is_directory: grant.is_directory,
      access_mode: grant.access_mode,
      scope: "session",
      source: "host_default",
      source_turn_id: null,
      policy_epoch: 1,
      created_at: 1,
      updated_at: 1,
    })),
  };
}

const composerDescriptor = () => ({
  ...makeHostDescriptor({
    capabilities: {
      workspace_isolation: true,
      session_path_grants: true,
      sandbox_backend: "seatbelt",
    },
  }),
});

describe("access scope defaults helpers", () => {
  it("converts default grants into session-shaped grant rows", () => {
    expect(defaultGrantsToSessionGrants(defaultsFixture())).toEqual([
      {
        grant_id: "/Users/me/data",
        canonical_path: "/Users/me/data",
        is_directory: true,
        access_mode: "read_only",
        scope: "session",
        source: "host_default",
        source_turn_id: null,
        policy_epoch: 0,
        created_at: 0,
        updated_at: 0,
      },
    ]);
    expect(defaultGrantsToSessionGrants(null)).toEqual([]);
  });

  it("compares grants order-insensitively by path and mode ignoring directory flags", () => {
    const defaults = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
        {
          canonical_path: "/Users/me/notes.md",
          is_directory: false,
          access_mode: "read_write",
        },
      ],
      capabilities: ["git", "terminal"],
    });
    const scope = matchingScope(defaults);
    expect(defaultsEqualScope(scope, defaults)).toBe(true);
    // Reordering and a different directory flag still compare equal.
    expect(
      defaultsEqualScope(
        {
          ...scope,
          grants: [
            { ...scope.grants[1], is_directory: true },
            { ...scope.grants[0], is_directory: false },
          ],
          capabilities: ["terminal", "git"],
        },
        defaults,
      ),
    ).toBe(true);
    // Mode and capability differences are detected.
    expect(
      defaultsEqualScope(
        {
          ...scope,
          grants: [
            { ...scope.grants[0], access_mode: "read_write" },
            scope.grants[1],
          ],
        },
        defaults,
      ),
    ).toBe(false);
    expect(
      defaultsEqualScope({ ...scope, capabilities: ["git"] }, defaults),
    ).toBe(false);
    // Legacy capability ids in defaults compare equal to their new ids.
    expect(
      defaultsEqualScope(
        { ...scope, capabilities: ["signing", "dev_tools"] },
        defaultsFixture({
          grants: defaults.grants,
          capabilities: ["dev_caches", "ssh_agent"],
        }),
      ),
    ).toBe(true);
    // The unrestricted override does not change path/capability equality.
    expect(
      defaultsEqualScope(
        { ...scope, isolation_mode: "unrestricted_override" },
        defaults,
      ),
    ).toBe(true);
  });
});

describe("AccessScopeSection defaults controls", () => {
  it("shows inherited status, disables Set as default when equal and hides Reset", () => {
    const defaults = defaultsFixture();
    render(
      <AccessScopeSection
        scope={matchingScope(defaults)}
        hostDefaults={defaults}
        onSetAsDefault={vi.fn()}
        onResetToDefaults={vi.fn()}
      />,
    );
    expect(screen.getByTestId("access-scope-source-status")).toHaveTextContent(
      "Inherited from defaults",
    );
    expect(screen.getByText("This session only")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Set as default" }),
    ).toBeDisabled();
    expect(
      screen.queryByRole("button", { name: "Reset" }),
    ).not.toBeInTheDocument();
  });

  it("shows Customized and calls Reset for a differing session", async () => {
    const user = userEvent.setup();
    const onResetToDefaults = vi.fn();
    render(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaultsFixture()}
        onSetAsDefault={vi.fn()}
        onResetToDefaults={onResetToDefaults}
      />,
    );
    expect(screen.getByTestId("access-scope-source-status")).toHaveTextContent(
      "Customized",
    );
    expect(screen.getAllByText("Customized").length).toBeGreaterThanOrEqual(2);
    expect(
      screen.getByRole("button", { name: "Set as default" }),
    ).toBeEnabled();
    await user.click(screen.getByRole("button", { name: "Reset" }));
    expect(onResetToDefaults).toHaveBeenCalledTimes(1);
    expect(
      screen.queryByTestId("access-scope-default-message"),
    ).not.toBeInTheDocument();
  });

  it("shows locked status, keeps Reset available and disables Set as default", () => {
    const defaults = defaultsFixture({ locked: true });
    render(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaults}
        onSetAsDefault={vi.fn()}
        onResetToDefaults={vi.fn()}
      />,
    );
    expect(screen.getByTestId("access-scope-source-status")).toHaveTextContent(
      "Defaults locked",
    );
    expect(screen.getByText("Defaults locked by policy")).toBeInTheDocument();
    const setDefault = screen.getByRole("button", { name: "Set as default" });
    expect(setDefault).toBeDisabled();
    expect(setDefault).toHaveAttribute(
      "title",
      "Defaults are locked by host policy",
    );
    expect(screen.getByRole("button", { name: "Reset" })).toBeEnabled();
  });

  it("saves the session as defaults with normalized capabilities and revision", async () => {
    const user = userEvent.setup();
    let resolveSave: (value: { ok: boolean }) => void = () => undefined;
    const savePromise = new Promise<{ ok: boolean }>((resolve) => {
      resolveSave = resolve;
    });
    const onSetAsDefault = vi.fn(
      (_input: SetAccessScopeDefaultInput) => savePromise,
    );
    const scope = scopeFixture({
      capabilities: ["docker", "ssh_agent", "dev_caches"],
      ssh_agent_access: false,
    });
    render(
      <AccessScopeSection
        scope={scope}
        hostDefaults={defaultsFixture({ revision: 7 })}
        onSetAsDefault={onSetAsDefault}
      />,
    );
    const button = screen.getByRole("button", { name: "Set as default" });
    await user.click(button);
    expect(onSetAsDefault).toHaveBeenCalledWith({
      grants: [
        {
          canonical_path: "/Users/me/projects/backend",
          is_directory: true,
          access_mode: "read_only",
        },
        {
          canonical_path: "/Users/me/Documents/API-Specs",
          is_directory: true,
          access_mode: "read_write",
        },
      ],
      capabilities: ["signing", "docker", "dev_tools"],
      expectedRevision: 7,
    });
    const payload = onSetAsDefault.mock.calls[0]?.[0];
    expect(payload).not.toHaveProperty("isolation_mode");
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();
    resolveSave({ ok: true });
    expect(
      await screen.findByTestId("access-scope-default-message"),
    ).toHaveTextContent("Saved as default");
    expect(
      screen.getByRole("button", { name: "Set as default" }),
    ).toBeInTheDocument();
  });

  it("shows the conflict copy when defaults changed in another session", async () => {
    const user = userEvent.setup();
    const onSetAsDefault = vi.fn(async () => ({
      ok: false,
      error: "conflict",
      conflict: true,
    }));
    render(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaultsFixture()}
        onSetAsDefault={onSetAsDefault}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Set as default" }));
    const message = await screen.findByTestId("access-scope-default-message");
    expect(message).toHaveTextContent(
      "Defaults changed in another session — refreshed latest defaults; review and try again.",
    );
    expect(message).toHaveAttribute("data-kind", "conflict");
  });

  it("shows the error message when saving defaults fails", async () => {
    const user = userEvent.setup();
    const onSetAsDefault = vi.fn(async () => ({
      ok: false,
      error: "Quota exceeded",
      conflict: false,
    }));
    render(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaultsFixture()}
        onSetAsDefault={onSetAsDefault}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Set as default" }));
    const message = await screen.findByTestId("access-scope-default-message");
    expect(message).toHaveTextContent("Quota exceeded");
    expect(message).toHaveAttribute("data-kind", "error");
  });

  it("treats a void save result as success and hides Set as default without a handler", async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaultsFixture()}
        onSetAsDefault={vi.fn()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Set as default" }));
    expect(
      await screen.findByTestId("access-scope-default-message"),
    ).toHaveTextContent("Saved as default");

    rerender(
      <AccessScopeSection
        scope={scopeFixture()}
        hostDefaults={defaultsFixture()}
      />,
    );
    expect(
      screen.queryByRole("button", { name: "Set as default" }),
    ).not.toBeInTheDocument();
  });
});

describe("Composer access scope popover shell", () => {
  it("toggles by click and closes on an outside mousedown without closing from inside", async () => {
    const user = userEvent.setup();
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
      />,
    );
    const trigger = screen.getByRole("button", { name: "Access Scope" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();

    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(popover.className).toContain("bottom-full");
    expect(popover.className).toContain("left-0");
    expect(popover.className).toContain("mb-2");
    expect(popover.className).toContain("z-30");
    expect(popover.className).toContain("w-[360px]");
    expect(popover.className).toContain("max-w-[calc(100vw-2rem)]");

    await user.click(within(popover).getByText("Access Scope"));
    expect(
      screen.getByTestId("composer-access-scope-popover"),
    ).toBeInTheDocument();

    fireEvent.mouseDown(document.body);
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    await user.click(trigger);
    expect(
      screen.getByTestId("composer-access-scope-popover"),
    ).toBeInTheDocument();
    await user.click(trigger);
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();
  });

  it("closes on Escape from the trigger and from the document", async () => {
    const user = userEvent.setup();
    render(
      <Composer
        thread={threadFixture}
        descriptor={composerDescriptor()}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
      />,
    );
    const trigger = screen.getByRole("button", { name: "Access Scope" });
    await user.click(trigger);
    expect(
      screen.getByTestId("composer-access-scope-popover"),
    ).toBeInTheDocument();
    fireEvent.keyDown(trigger, { key: "Escape" });
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();

    await user.click(trigger);
    expect(
      screen.getByTestId("composer-access-scope-popover"),
    ).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByTestId("composer-access-scope-popover"),
      ).not.toBeInTheDocument(),
    );
  });
});

describe("ThreadWorkspace draft access scope inheritance", () => {
  const renderDraft = (
    hostAccessDefaults: HostAccessScopeDefaults | null | undefined,
    onSubmit: ThreadWorkspaceProps["onComposerSubmit"] = vi.fn(
      async () => true,
    ),
  ) => {
    const view = render(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={onSubmit}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={hostAccessDefaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    return { view, onSubmit };
  };

  it("seeds the draft scope from host defaults and resets edits back to them", async () => {
    const user = userEvent.setup();
    const defaults = defaultsFixture();
    renderDraft(defaults);
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).getByText("Authorized Paths (1)"),
    ).toBeInTheDocument();
    expect(within(popover).getByTitle("/Users/me/data")).toBeInTheDocument();
    expect(
      within(popover).getByTestId("access-scope-source-status"),
    ).toHaveTextContent("Inherited from defaults");
    await user.click(
      within(popover).getByRole("tab", { name: "Session Capabilities (1/10)" }),
    );
    const gitSwitch = within(popover).getByRole("switch", {
      name: "Git & GitHub CLI",
    });
    expect(gitSwitch).toHaveAttribute("aria-checked", "true");

    await user.click(gitSwitch);
    expect(gitSwitch).toHaveAttribute("aria-checked", "false");
    expect(
      within(popover).getByTestId("access-scope-source-status"),
    ).toHaveTextContent("Customized");
    const reset = within(popover).getByRole("button", { name: "Reset" });
    await user.click(reset);
    await waitFor(() =>
      expect(gitSwitch).toHaveAttribute("aria-checked", "true"),
    );
    expect(
      within(popover).getByTestId("access-scope-source-status"),
    ).toHaveTextContent("Inherited from defaults");
  });

  it("follows new defaults only while the draft is untouched and submits them", async () => {
    const user = userEvent.setup();
    const first = defaultsFixture();
    const { view, onSubmit } = renderDraft(first);
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    let popover = screen.getByTestId("composer-access-scope-popover");
    expect(within(popover).getByTitle("/Users/me/data")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Access Scope" }));

    const second = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/second",
          is_directory: false,
          access_mode: "read_write",
        },
      ],
      capabilities: ["terminal"],
      revision: 5,
    });
    view.rerender(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={onSubmit}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={second}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      await within(popover).findByTitle("/Users/me/second"),
    ).toBeInTheDocument();
    expect(
      within(popover).getByRole("tab", {
        name: "Session Capabilities (1/10)",
      }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Access Scope" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "hello draft scope",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        draftPathGrants: [
          {
            path: "/Users/me/second",
            access_mode: "read_write",
            source: "host_default",
          },
        ],
        draftCapabilities: ["terminal"],
      }),
    );
  });

  it("omits scope keys for an untouched draft without host defaults", async () => {
    const user = userEvent.setup();
    const cases: (HostAccessScopeDefaults | undefined)[] = [
      undefined,
      defaultsFixture({ grants: [], capabilities: [], revision: 1 }),
    ];
    for (const hostDefaults of cases) {
      const onSubmit = vi.fn(async (_draft: ComposerDraft) => true);
      const { view } = renderDraft(hostDefaults, onSubmit);
      await user.type(
        screen.getByRole("textbox", { name: "Message" }),
        "plain draft",
      );
      await user.click(screen.getByRole("button", { name: "Send" }));
      await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
      const payload = onSubmit.mock.calls[0]?.[0];
      expect(payload).not.toHaveProperty("draftPathGrants");
      expect(payload).not.toHaveProperty("draftCapabilities");
      expect(payload).not.toHaveProperty("draftSshAgentAccess");
      view.unmount();
    }
  });

  it("submits explicit empty arrays after removing inherited paths and clearing capabilities", async () => {
    const user = userEvent.setup();
    const defaults = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: ["git"],
    });
    const onSubmit = vi.fn(async (_draft: ComposerDraft) => true);
    renderDraft(defaults, onSubmit);
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    await user.click(
      within(popover).getByRole("button", {
        name: "Revoke /Users/me/data",
      }),
    );
    await user.click(
      within(popover).getByRole("tab", { name: "Session Capabilities (1/10)" }),
    );
    await user.click(
      within(popover).getByRole("switch", { name: "Git & GitHub CLI" }),
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "removed inherited scope",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        draftPathGrants: [],
        draftCapabilities: [],
      }),
    );
    expect(onSubmit.mock.calls[0]?.[0]).not.toHaveProperty(
      "draftSshAgentAccess",
    );
  });

  it("does not overwrite an edited draft when new defaults arrive", async () => {
    const user = userEvent.setup();
    const first = defaultsFixture();
    const { view, onSubmit } = renderDraft(first);
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    await user.click(
      within(popover).getByRole("button", {
        name: "Toggle access mode for /Users/me/data",
      }),
    );
    expect(
      within(popover).getByTestId("access-scope-source-status"),
    ).toHaveTextContent("Customized");

    const second = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/other",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      revision: 6,
    });
    view.rerender(
      <ThreadWorkspace
        thread={undefined}
        selectedProjectId="project-1"
        projects={[projectFixture]}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={onSubmit}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        hostAccessDefaults={second}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    expect(within(popover).getByTitle("/Users/me/data")).toBeInTheDocument();
    expect(
      within(popover).queryByTitle("/Users/me/other"),
    ).not.toBeInTheDocument();
    const toggle = within(popover).getByRole("button", {
      name: "Toggle access mode for /Users/me/data",
    });
    expect(toggle).toHaveTextContent("RW");
  });
});

describe("ThreadWorkspace persistent access scope reset", () => {
  it("applies host defaults to the persistent session through sequential commands", async () => {
    const user = userEvent.setup();
    const defaults = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_only",
        },
        {
          canonical_path: "/Users/me/extra",
          is_directory: true,
          access_mode: "read_write",
        },
      ],
      capabilities: ["terminal"],
      revision: 4,
    });
    const scope = scopeFixture({
      grants: [
        {
          grant_id: "grant-data",
          canonical_path: "/Users/me/data",
          is_directory: true,
          access_mode: "read_write",
          scope: "session",
          source: "pre_grant_panel",
          source_turn_id: null,
          policy_epoch: 1,
          created_at: 1,
          updated_at: 1,
        },
        {
          grant_id: "grant-other",
          canonical_path: "/Users/me/other",
          is_directory: true,
          access_mode: "read_only",
          scope: "session",
          source: "pre_grant_panel",
          source_turn_id: null,
          policy_epoch: 1,
          created_at: 1,
          updated_at: 1,
        },
      ],
      capabilities: ["git"],
    });
    const onCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "thread_path_grant_update_mode") {
        throw new Error("transient");
      }
      return { ok: true };
    });
    render(
      <ThreadWorkspace
        thread={threadFixture}
        turns={[]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={onCommand}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        accessScope={scope}
        hostAccessDefaults={defaults}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).getByTestId("access-scope-source-status"),
    ).toHaveTextContent("Customized");
    await user.click(within(popover).getByRole("button", { name: "Reset" }));
    await waitFor(() => {
      const calls = onCommand.mock.calls.map(([command]) => command);
      expect(calls).toEqual([
        {
          method: "thread_path_grant_update_mode",
          thread_id: "thread-1",
          grant_id: "grant-data",
          access_mode: "read_only",
        },
        {
          method: "thread_path_grant_revoke",
          thread_id: "thread-1",
          grant_id: "grant-other",
        },
        {
          method: "thread_path_grant_add",
          thread_id: "thread-1",
          path: "/Users/me/extra",
          access_mode: "read_write",
          scope: "session",
          source: "pre_grant_panel",
        },
        {
          method: "thread_isolation_update",
          thread_id: "thread-1",
          capabilities: ["terminal"],
        },
      ]);
    });
  });
});
