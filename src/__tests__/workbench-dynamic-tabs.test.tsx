import { NO_PROJECT_ID } from "@braid/client-runtime";
import type {
  AttachmentInfo,
  BrowserSession,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginSummary,
  ToolCallProgress,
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
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  MAX_BROWSER_TAB_TITLE_LENGTH,
  MAX_WORKBENCH_TAB_SCOPES,
  MAX_WORKBENCH_TABS_PER_SCOPE,
  MAX_WORKBENCH_TABS_STORAGE_BYTES,
  type ReviewDrawer,
  useReviewDrawer,
  WORKBENCH_TABS_STORAGE_KEY,
} from "../app/use-review-drawer";
import type { ReviewClient } from "../features/review/DiffViewer";
import {
  attachmentTabId,
  blobTabId,
  boundScopedTabs,
  diffTabId,
  EMPTY_TAB_STATE,
  filesTabId,
  fileTabId,
  keepOnlyTab,
  MAX_BROWSER_TAB_FAVICON_URL_LENGTH,
  normalizeBrowserTabFaviconUrl,
  normalizeTabFilePath,
  removeTab,
  removeTabsToRight,
  type ScopedTabState,
  subagentTabId,
  tabFileBaseName,
  toolTabId,
  upsertTab,
  type WorkbenchTab,
} from "../features/review/tabs";
import { WorkbenchPanel } from "../features/review/WorkbenchPanel";
import { I18nProvider, type Language } from "../lib/i18n";
import {
  createFakeClient,
  hostDescriptor,
  noProjectProject,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  subagentHistoryResult,
  subagentItem,
  subagentRun,
  subagentSummary,
  thread,
  workspaceFixture,
} from "./support/app-flow-harness";

function makeToolCall(
  overrides: Partial<ToolCallProgress> = {},
): ToolCallProgress {
  return {
    tool_call_id: "tool-1",
    name: "shell",
    category: "command",
    status: "completed",
    title: "Run unit tests",
    input: "pnpm test",
    output_preview: "ok 12 passed",
    blob_sha256: null,
    exit_code: 0,
    started_at: 100,
    finished_at: 105,
    metadata: {
      files: [],
      todos: [],
    },
    ...overrides,
  };
}

function makeAttachment(
  overrides: Partial<AttachmentInfo> = {},
): AttachmentInfo {
  return {
    attachment_id: "att-1",
    thread_id: "thread-1",
    name: "spec.md",
    mime_type: "text/markdown",
    size_bytes: 128,
    sha256: "deadbeef".repeat(8),
    created_at: 100,
    ...overrides,
  };
}

function browserSessionFixture(
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    session_id: "session-1",
    space_id: "space-1",
    thread_id: "thread-1",
    target_id: "target-1",
    url: "https://docs.example.com/",
    title: "Docs page",
    favicon_url: "https://docs.example.com/favicon.ico",
    muted: false,
    loading: false,
    status: "active",
    last_snapshot_id: null,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

const WORKTREE_ROOT = "/worktrees/braid/review";

function setupFilesClient(client: ReturnType<typeof createFakeClient>) {
  client.http.listFs = vi.fn(async (path?: string) => ({
    current_path: path ?? WORKTREE_ROOT,
    parent_path: path && path !== WORKTREE_ROOT ? WORKTREE_ROOT : null,
    roots: [WORKTREE_ROOT],
    entries:
      path === `${WORKTREE_ROOT}/src`
        ? [
            {
              name: "app.ts",
              path: `${WORKTREE_ROOT}/src/app.ts`,
              kind: "file" as const,
            },
            {
              name: "utils.ts",
              path: `${WORKTREE_ROOT}/src/utils.ts`,
              kind: "file" as const,
            },
          ]
        : [
            {
              name: "README.md",
              path: `${WORKTREE_ROOT}/README.md`,
              kind: "file" as const,
            },
            {
              name: "src",
              path: `${WORKTREE_ROOT}/src`,
              kind: "directory" as const,
            },
          ],
  }));
  client.http.getWorkspaceFile = vi.fn(async (_wsId: string, path: string) => {
    if (path === "src/app.ts") {
      return new Blob(["export const answer = 42;\n"], {
        type: "text/plain; charset=utf-8",
      });
    }
    if (path === "README.md") {
      return new Blob(["# Braid Readme\n"], {
        type: "text/markdown; charset=utf-8",
      });
    }
    return new Blob([`content of ${path}`], {
      type: "text/plain; charset=utf-8",
    });
  });
}

function storedScopes(): Record<string, ScopedTabState> {
  const raw = localStorage.getItem(WORKBENCH_TABS_STORAGE_KEY);
  return raw ? (JSON.parse(raw) as Record<string, ScopedTabState>) : {};
}

describe("dynamic workbench tab state machine", () => {
  it("normalizes absolute, Windows, and dot-relative paths into stable tab ids", () => {
    expect(normalizeTabFilePath("/work/braid/src/app.ts", "/work/braid/")).toBe(
      "src/app.ts",
    );
    expect(normalizeTabFilePath("./src/app.ts", "/work/braid")).toBe(
      "src/app.ts",
    );
    expect(normalizeTabFilePath("C:\\repo\\src\\app.ts", "C:\\repo")).toBe(
      "src/app.ts",
    );
    expect(tabFileBaseName("src/features/review/tabs.ts")).toBe("tabs.ts");
    expect(fileTabId("workspace", "ws-1", "src/app.ts")).toBe(
      "file:workspace:ws-1:src/app.ts",
    );
  });

  it("deduplicates tabs by unique id and updates diff focusNonce in place", () => {
    let state: ScopedTabState = EMPTY_TAB_STATE;
    state = upsertTab(state, {
      id: diffTabId("ws-1"),
      kind: "diff",
      workspaceId: "ws-1",
      title: "Review",
      focusPath: "src/a.ts",
      focusNonce: 1,
    });
    state = upsertTab(state, {
      id: filesTabId("workspace", "ws-1"),
      kind: "files",
      scope: "workspace",
      scopeId: "ws-1",
      title: "Files",
    });
    expect(state.tabs).toHaveLength(2);
    expect(state.activeTabId).toBe(filesTabId("workspace", "ws-1"));

    // Re-upserting diff focuses it without duplicating and bumps focusNonce.
    state = upsertTab(state, {
      id: diffTabId("ws-1"),
      kind: "diff",
      workspaceId: "ws-1",
      title: "Review",
      focusPath: "src/b.ts",
    });
    expect(state.tabs).toHaveLength(2);
    expect(state.activeTabId).toBe(diffTabId("ws-1"));
    const diff = state.tabs[0];
    expect(diff.kind).toBe("diff");
    if (diff.kind === "diff") {
      expect(diff.focusPath).toBe("src/b.ts");
      expect(diff.focusNonce).toBe(2);
    }
  });

  it("reuses an existing browser tab without resetting its page title", () => {
    const id = "browser:thread:local:thread-1";
    let state = upsertTab(EMPTY_TAB_STATE, {
      id,
      kind: "browser",
      projectId: "proj-1",
      threadId: "thread-1",
      title: "Browser · braid",
    });
    expect(state.tabs).toHaveLength(1);
    expect(state.tabs[0]?.title).toBe("Browser · braid");

    state = {
      ...state,
      tabs: state.tabs.map((tab) =>
        tab.kind === "browser" ? { ...tab, title: "Linked Docs" } : tab,
      ),
    };
    state = upsertTab(state, {
      id,
      kind: "browser",
      projectId: "proj-1",
      threadId: "thread-1",
      title: "Browser · braid",
    });
    expect(state.tabs).toHaveLength(1);
    expect(state.tabs[0]?.title).toBe("Linked Docs");
  });

  it("normalizes safe browser tab favicon URLs and rejects unsafe payloads", () => {
    expect(
      normalizeBrowserTabFaviconUrl("  https://example.com/favicon.ico  "),
    ).toBe("https://example.com/favicon.ico");
    expect(
      normalizeBrowserTabFaviconUrl("http://127.0.0.1:3000/icon.png"),
    ).toBe("http://127.0.0.1:3000/icon.png");
    expect(
      normalizeBrowserTabFaviconUrl("data:image/png;base64,iVBORw0KGgo="),
    ).toBe("data:image/png;base64,iVBORw0KGgo=");
    expect(
      normalizeBrowserTabFaviconUrl(
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'></svg>",
      ),
    ).toBe("data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'></svg>");
    expect(normalizeBrowserTabFaviconUrl("javascript:alert(1)")).toBeNull();
    expect(normalizeBrowserTabFaviconUrl("file:///etc/passwd")).toBeNull();
    expect(
      normalizeBrowserTabFaviconUrl("data:text/html,<script>1</script>"),
    ).toBeNull();
    expect(
      normalizeBrowserTabFaviconUrl(
        "data:image/svg+xml,<svg onload=alert(1)><script></script></svg>",
      ),
    ).toBeNull();
    expect(
      normalizeBrowserTabFaviconUrl(
        `data:image/png;base64,${"A".repeat(MAX_BROWSER_TAB_FAVICON_URL_LENGTH)}`,
      ),
    ).toBeNull();
    expect(
      normalizeBrowserTabFaviconUrl("https://example.com/\u0007icon.png"),
    ).toBeNull();
    expect(normalizeBrowserTabFaviconUrl("   ")).toBeNull();
    expect(normalizeBrowserTabFaviconUrl(null)).toBeNull();
    expect(normalizeBrowserTabFaviconUrl(undefined)).toBeNull();
  });

  it("preserves a browser tab's live favicon when merging an incoming tab", () => {
    const id = "browser:thread:local:thread-1";
    let state = upsertTab(EMPTY_TAB_STATE, {
      id,
      kind: "browser",
      sessionId: "session-1",
      title: "Docs",
      faviconUrl: "https://docs.example.com/favicon.ico",
    });
    state = upsertTab(state, {
      id,
      kind: "browser",
      sessionId: "session-1",
      title: "Docs",
      faviconUrl: "https://other.example.com/icon.png",
    });
    expect(state.tabs[0]?.kind === "browser" && state.tabs[0].faviconUrl).toBe(
      "https://docs.example.com/favicon.ico",
    );

    // An existing tab without a favicon adopts the incoming one.
    const secondId = "browser:thread:local:thread-2";
    state = upsertTab(state, {
      id: secondId,
      kind: "browser",
      sessionId: "session-2",
      title: "Second",
    });
    state = upsertTab(state, {
      id: secondId,
      kind: "browser",
      sessionId: "session-2",
      title: "Second",
      faviconUrl: "https://second.example.com/favicon.ico",
    });
    const second = state.tabs.find((tab) => tab.id === secondId);
    expect(second?.kind === "browser" && second.faviconUrl).toBe(
      "https://second.example.com/favicon.ico",
    );
  });

  it("merges file line and tool/attachment metadata when reusing existing tabs", () => {
    let state: ScopedTabState = EMPTY_TAB_STATE;
    state = upsertTab(state, {
      id: fileTabId("workspace", "ws-1", "src/app.ts"),
      kind: "file",
      scope: "workspace",
      scopeId: "ws-1",
      path: "src/app.ts",
      title: "app.ts",
      line: 10,
    });
    state = upsertTab(state, {
      id: fileTabId("workspace", "ws-1", "src/app.ts"),
      kind: "file",
      scope: "workspace",
      scopeId: "ws-1",
      path: "src/app.ts",
      title: "app.ts",
    });
    expect(state.tabs).toHaveLength(1);
    expect(state.tabs[0].kind === "file" && state.tabs[0].line).toBe(10);

    const tool = makeToolCall();
    state = upsertTab(state, {
      id: toolTabId("thread-1", tool.tool_call_id),
      kind: "tool",
      threadId: "thread-1",
      toolCallId: tool.tool_call_id,
      title: "Run unit tests",
    });
    state = upsertTab(state, {
      id: toolTabId("thread-1", tool.tool_call_id),
      kind: "tool",
      threadId: "thread-1",
      toolCallId: tool.tool_call_id,
      title: "Run unit tests",
      tool,
    });
    const toolTab = state.tabs.find((t) => t.kind === "tool");
    expect(toolTab?.kind === "tool" && toolTab.tool?.tool_call_id).toBe(
      "tool-1",
    );

    const att = makeAttachment();
    state = upsertTab(state, {
      id: attachmentTabId("thread-1", att.attachment_id),
      kind: "attachment",
      threadId: "thread-1",
      attachmentId: att.attachment_id,
      title: att.name,
      attachment: att,
    });
    expect(
      state.tabs.some(
        (t) => t.id === attachmentTabId("thread-1", att.attachment_id),
      ),
    ).toBe(true);
    expect(blobTabId("thread-1", "abc")).toBe("blob:thread-1:abc");
    expect(subagentTabId("thread-1", "sub-1")).toBe("subagent:thread-1:sub-1");
  });

  it("falls back focus to right sibling then left sibling on close, and empties on last tab", () => {
    let state: ScopedTabState = EMPTY_TAB_STATE;
    const idA = fileTabId("workspace", "ws-1", "a.ts");
    const idB = fileTabId("workspace", "ws-1", "b.ts");
    const idC = fileTabId("workspace", "ws-1", "c.ts");
    for (const [id, name] of [
      [idA, "a.ts"],
      [idB, "b.ts"],
      [idC, "c.ts"],
    ]) {
      state = upsertTab(state, {
        id,
        kind: "file",
        scope: "workspace",
        scopeId: "ws-1",
        path: name,
        title: name,
      });
    }
    // Activate middle tab B and close it -> right sibling C becomes active.
    state = { ...state, activeTabId: idB };
    state = removeTab(state, idB);
    expect(state.tabs.map((t) => t.id)).toEqual([idA, idC]);
    expect(state.activeTabId).toBe(idC);

    // Close rightmost active tab C -> left sibling A becomes active.
    state = removeTab(state, idC);
    expect(state.tabs.map((t) => t.id)).toEqual([idA]);
    expect(state.activeTabId).toBe(idA);

    // Close last remaining tab A -> empty state.
    state = removeTab(state, idA);
    expect(state.tabs).toEqual([]);
    expect(state.activeTabId).toBeNull();
  });

  it("supports keepOnlyTab and removeTabsToRight safely", () => {
    let state: ScopedTabState = EMPTY_TAB_STATE;
    const ids = ["a.ts", "b.ts", "c.ts", "d.ts"].map((name) =>
      fileTabId("workspace", "ws-1", name),
    );
    for (const name of ["a.ts", "b.ts", "c.ts", "d.ts"]) {
      state = upsertTab(state, {
        id: fileTabId("workspace", "ws-1", name),
        kind: "file",
        scope: "workspace",
        scopeId: "ws-1",
        path: name,
        title: name,
      });
    }
    // Unknown id is a no-op.
    expect(removeTabsToRight(state, "missing")).toBe(state);
    expect(keepOnlyTab(state, "missing")).toBe(state);

    // Removing tabs to the right of b.ts drops c.ts and d.ts and shifts active to b.ts.
    const trimmed = removeTabsToRight(state, ids[1]);
    expect(trimmed.tabs.map((t) => t.id)).toEqual([ids[0], ids[1]]);
    expect(trimmed.activeTabId).toBe(ids[1]);

    // Keeping only a.ts leaves just a.ts active.
    const solo = keepOnlyTab(trimmed, ids[0]);
    expect(solo.tabs.map((t) => t.id)).toEqual([ids[0]]);
    expect(solo.activeTabId).toBe(ids[0]);
  });

  it("bounds runtime scopes and tabs while keeping the target scope and a valid active tab", () => {
    const scopes: Record<string, ScopedTabState> = {};
    for (let index = 0; index < MAX_WORKBENCH_TAB_SCOPES + 2; index += 1) {
      const key = `thread:local:scope-${index}`;
      scopes[key] = {
        tabs: [
          {
            id: fileTabId("workspace", `ws-${index}`, "a.ts"),
            kind: "file",
            scope: "workspace",
            scopeId: `ws-${index}`,
            path: "a.ts",
            title: "a.ts",
          },
        ],
        activeTabId: fileTabId("workspace", `ws-${index}`, "a.ts"),
      };
    }
    const keepKey = "thread:local:scope-1";
    const bounded = boundScopedTabs(
      scopes,
      keepKey,
      MAX_WORKBENCH_TAB_SCOPES,
      MAX_WORKBENCH_TABS_PER_SCOPE,
    );
    const keys = Object.keys(bounded);
    expect(keys).toHaveLength(MAX_WORKBENCH_TAB_SCOPES);
    expect(keys[keys.length - 1]).toBe(keepKey);
    expect(keys).not.toContain("thread:local:scope-0");
    expect(keys).toContain(
      `thread:local:scope-${MAX_WORKBENCH_TAB_SCOPES + 1}`,
    );

    const manyTabs = Array.from(
      { length: MAX_WORKBENCH_TABS_PER_SCOPE + 3 },
      (_, index) => ({
        id: fileTabId("workspace", "ws-1", `file-${index}.ts`),
        kind: "file" as const,
        scope: "workspace" as const,
        scopeId: "ws-1",
        path: `file-${index}.ts`,
        title: `file-${index}.ts`,
      }),
    );
    const tabBounded = boundScopedTabs(
      {
        [keepKey]: { tabs: manyTabs, activeTabId: manyTabs[0].id },
      },
      keepKey,
      MAX_WORKBENCH_TAB_SCOPES,
      MAX_WORKBENCH_TABS_PER_SCOPE,
    )[keepKey];
    expect(tabBounded?.tabs).toHaveLength(MAX_WORKBENCH_TABS_PER_SCOPE);
    expect(tabBounded?.tabs[0]?.id).toBe(manyTabs[3].id);
    expect(tabBounded?.activeTabId).toBe(manyTabs[manyTabs.length - 1].id);
  });
});

describe("dynamic multi-tab right workbench integration", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("stays completely hidden when empty and opens Review / Files dynamically from the context panel", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });

    renderApp(client);
    await openThread("Auth refactor");

    // No tabs open -> panel and resize separator are completely absent.
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(
      screen.queryByRole("separator", { name: "Resize workbench panel" }),
    ).toBeNull();

    // Open Review -> single Review tab appears; no fixed Files/Terminal/Quick actions tabs.
    await user.click(screen.getByTestId("session-context-changes-open"));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getAllByRole("tab")).toHaveLength(1);
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(within(panel).queryByRole("tab", { name: "Files" })).toBeNull();
    expect(within(panel).queryByRole("tab", { name: /terminal/i })).toBeNull();
    expect(
      within(panel).queryByRole("tab", { name: /quick actions/i }),
    ).toBeNull();

    // Open Files -> now two tabs, Files is active.
    await user.click(screen.getByRole("button", { name: "Files" }));
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Clicking Review while Files is active focuses existing Review tab (does not duplicate).
    await user.click(screen.getByTestId("session-context-changes-open"));
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Close Files via its tab close button so Review is the sole remaining tab.
    await user.click(
      within(panel).getByRole("button", { name: "Close Files" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(1);
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Close Review via its tab close button; the empty panel hides.
    await user.click(
      within(panel).getByRole("button", { name: "Close Review" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
  });

  it("opens single-file tabs from Files tree and reuses the same tab from timeline FilePreview", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);

    const fileReadTool: ToolCallProgress = makeToolCall({
      tool_call_id: "tool-read-app",
      name: "read_file",
      category: "file_read",
      title: "Read src/app.ts",
      input: JSON.stringify({ path: `${WORKTREE_ROOT}/src/app.ts` }),
      output_preview: null,
      metadata: {
        files: [{ path: `${WORKTREE_ROOT}/src/app.ts` }],
        todos: [],
      },
    });
    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            user_message: { text: "inspect app.ts", attachments: [] },
            assistant_message: "Checked app.ts",
            tool_calls: [fileReadTool],
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    // Open Files tree, expand src/, click app.ts -> opens dedicated app.ts tab.
    await user.click(screen.getByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(await within(panel).findByRole("button", { name: "src" }));
    await user.click(
      await within(panel).findByRole("button", { name: "app.ts" }),
    );

    await waitFor(() =>
      expect(
        within(panel).getByRole("tab", { name: "app.ts" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    expect(await within(panel).findByText(/answer = 42/)).toBeInTheDocument();

    // Switch back to Files tab so app.ts is inactive, then open src/app.ts from timeline FilePreview.
    await user.click(within(panel).getByRole("tab", { name: "Files" }));
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Expand work log & tool row in timeline to reveal FilePreview's "Open in tab" button.
    const workToggle = screen.getByRole("button", { name: /Work log:/i });
    await user.click(workToggle);
    await user.click(screen.getByRole("button", { name: "Read src/app.ts" }));
    await user.click(
      await screen.findByRole("button", { name: /open app\.ts in tab/i }),
    );

    // Must reuse the existing app.ts tab (still only 2 tabs: Files + app.ts) and focus it.
    await waitFor(() =>
      expect(
        within(panel).getByRole("tab", { name: "app.ts" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);

    // Reload button re-fetches the file content.
    const callsBeforeReload = (
      client.http.getWorkspaceFile as ReturnType<typeof vi.fn>
    ).mock.calls.length;
    await user.click(
      within(panel).getByRole("button", { name: "Reload file" }),
    );
    await waitFor(() =>
      expect(
        (client.http.getWorkspaceFile as ReturnType<typeof vi.fn>).mock.calls
          .length,
      ).toBeGreaterThan(callsBeforeReload),
    );
  });

  it("opens a clicked changed file from the turn summary in a content tab", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            tool_calls: [
              makeToolCall({
                tool_call_id: "tool-edit-app",
                name: "edit",
                category: "file_change",
                title: "Edit src/app.ts",
                input: JSON.stringify({
                  path: `${WORKTREE_ROOT}/src/app.ts`,
                }),
                output_preview: "Edited src/app.ts",
                metadata: {
                  files: [
                    {
                      path: `${WORKTREE_ROOT}/src/app.ts`,
                      additions: 1,
                      deletions: 0,
                      diff: null,
                    },
                  ],
                  todos: [],
                },
              }),
            ],
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    const summary = screen.getByLabelText("Changed files");
    const path = summary.querySelector('[title="src/app.ts"]') as HTMLElement;
    expect(path, "the summary names the changed file").not.toBeNull();
    const row = path.closest("button") as HTMLElement;
    expect(row).not.toBeNull();
    await user.click(row);

    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(
        within(panel).getByRole("tab", { name: "app.ts" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    expect(await within(panel).findByText(/answer = 42/)).toBeInTheDocument();
  });

  it("opens a clicked edit-group file from the work log in a content tab", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            tool_calls: [
              makeToolCall({
                tool_call_id: "tool-edit-readme",
                name: "edit",
                category: "file_change",
                title: "Edit README.md",
                input: JSON.stringify({ path: `${WORKTREE_ROOT}/README.md` }),
                output_preview: "Edited README.md",
                metadata: {
                  files: [
                    {
                      path: `${WORKTREE_ROOT}/README.md`,
                      additions: 2,
                      deletions: 0,
                      diff: null,
                    },
                  ],
                  todos: [],
                },
              }),
            ],
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    const editGroup = document.querySelector(
      '[data-tool-group="edit"]',
    ) as HTMLElement;
    expect(editGroup).not.toBeNull();
    const groupToggle = editGroup.querySelector("button") as HTMLElement;
    await user.click(groupToggle);
    const path = (await within(editGroup).findByText(
      "README.md",
    )) as HTMLElement;
    await user.click(path.closest("button") as HTMLElement);

    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(
        within(panel).getByRole("tab", { name: "README.md" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    expect(await within(panel).findByText(/Braid Readme/)).toBeInTheDocument();
  });

  it("resolves a bare assistant file name through workspace search before opening the file tab", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    const searchWorkspaceFiles = vi.fn(
      async (_workspaceId: string, query: string) => ({
        entries:
          query === "quotaFormat.ts"
            ? [
                {
                  path: "src/features/provider-quota/quotaFormat.ts",
                  name: "quotaFormat.ts",
                },
              ]
            : [],
        truncated: false,
      }),
    );
    const getWorkspaceFile = vi.fn(
      async (_workspaceId: string, path: string) => {
        if (path === "src/features/provider-quota/quotaFormat.ts") {
          return new Blob(["export function compactQuotaSummary() {}\n"], {
            type: "text/plain; charset=utf-8",
          });
        }
        throw Object.assign(new Error("File not found"), {
          status: 404,
          code: "not_found",
        });
      },
    );
    Object.assign(client.http, { searchWorkspaceFiles, getWorkspaceFile });
    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            assistant_message: "修改 `quotaFormat.ts` 中的额度摘要函数。",
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    await user.click(
      await screen.findByRole("button", {
        name: "Open quotaFormat.ts in a tab",
      }),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(searchWorkspaceFiles).toHaveBeenCalledWith(
        "ws-1",
        "quotaFormat.ts",
      ),
    );
    await waitFor(() =>
      expect(getWorkspaceFile).toHaveBeenCalledWith(
        "ws-1",
        "src/features/provider-quota/quotaFormat.ts",
      ),
    );
    expect(
      within(panel).getByRole("tab", { name: "quotaFormat.ts" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      await within(panel).findByText(/compactQuotaSummary/),
    ).toBeInTheDocument();
    expect(within(panel).queryByText("File not found.")).toBeNull();
  });

  it("opens a file tab from an assistant path pill and Review from a change-summary pill", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    descriptor.capabilities = {
      ...descriptor.capabilities,
      supports_paginated_diff: true,
    };
    client.store.setHostDescriptor(client.hostId, descriptor);
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    client.http.getDiff.mockResolvedValue({
      files: [{ path: "src/utils.ts", additions: 2, deletions: 1 }],
      patches: [{ path: "src/utils.ts", patch: "@@ -1 +1 @@\n-old\n+new" }],
      next_cursor: null,
      has_more: false,
    });
    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            user_message: { text: "refactor the entry point", attachments: [] },
            assistant_message: [
              "Updated the entry point in src/app.ts and kept the wiring.",
              "",
              "- src/app.ts",
              "- src/utils.ts",
            ].join("\n"),
            tool_calls: [
              makeToolCall({
                tool_call_id: "tool-edit-app",
                name: "edit",
                category: "file_change",
                title: "Edit src/app.ts",
                input: JSON.stringify({
                  path: `${WORKTREE_ROOT}/src/app.ts`,
                }),
                output_preview: "Edited src/app.ts",
                metadata: {
                  files: [
                    {
                      path: `${WORKTREE_ROOT}/src/app.ts`,
                      additions: 1,
                      deletions: 0,
                      diff: null,
                    },
                  ],
                  todos: [],
                },
              }),
            ],
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    // A prose path shows only its base name and opens the file tab.
    const prosePill = await screen.findByRole("button", {
      name: "Open src/app.ts in a tab",
    });
    expect(prosePill).toHaveTextContent(/^app\.ts$/);
    expect(prosePill).toHaveAttribute("title", "src/app.ts");
    await user.click(prosePill);

    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "app.ts" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(await within(panel).findByText(/answer = 42/)).toBeInTheDocument();

    // The two-line path run renders as one changed-files block whose pill opens Review.
    expect(screen.getByText("Changed files · 2 files")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Open review diff for src/utils.ts" }),
    );
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      within(panel).getAllByText(/src\/utils\.ts/).length,
      "review diff focused on the clicked summary path",
    ).toBeGreaterThan(0);
  });

  it("opens multiple subagents in right-hand tabs while keeping the parent timeline visible", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const runA = subagentRun({
      subagent_id: "sub-a",
      title: "Audit routes",
      status: "completed",
      result_preview: "Routes look good",
    });
    const runB = subagentRun({
      subagent_id: "sub-b",
      title: "Check security",
      status: "completed",
      result_preview: "No leaks found",
    });
    client.subagentHistories["sub-a"] = subagentHistoryResult(runA, [
      subagentItem(1, { text: "Route item 1" }),
    ]);
    client.subagentHistories["sub-b"] = subagentHistoryResult(runB, [
      subagentItem(1, { text: "Security item 1" }),
    ]);

    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            user_message: { text: "check repo", attachments: [] },
            assistant_message: "Parent summary message",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sub-a",
            title: "Audit routes",
            status: "completed",
            result_preview: "Routes look good",
          }),
          subagentSummary({
            subagent_id: "sub-b",
            title: "Check security",
            status: "completed",
            result_preview: "No leaks found",
          }),
        ],
      },
    );

    renderApp(client);
    await openThread("Auth refactor");

    // Subagents no longer render in the timeline; finished runs live under the
    // session card's History disclosure.
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    expect(timeline.querySelector("[data-subagent-id]")).toBeNull();
    expect(timeline.querySelector("[data-subagent-group]")).toBeNull();
    const history = await waitFor(() => {
      const toggle = document.querySelector(
        "[data-session-context-history-toggle]",
      );
      expect(toggle, "history toggle").not.toBeNull();
      return toggle as HTMLElement;
    });
    expect(history).toHaveTextContent("History (2)");
    await user.click(history);
    const card = screen.getByTestId("session-context-panel");

    // Click first subagent in the session card -> opens right tab without hiding parent timeline.
    await user.click(
      within(card).getByRole("button", { name: /Audit routes/i }),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(panel).getByRole("tab", { name: "Audit routes" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      panel.querySelector('[data-workbench-tab-id="subagent:thread-1:sub-a"]'),
    ).not.toBeNull();
    // Parent timeline stays rendered alongside the right tab.
    expect(screen.getByTestId("virtual-timeline-scroll")).toBeInTheDocument();
    expect(screen.getByText("Parent summary message")).toBeInTheDocument();
    // Embedded SubagentPanel omits Back button and does not steal data-primary-scroll.
    expect(within(panel).queryByRole("button", { name: /back/i })).toBeNull();
    expect(panel.querySelector('[data-primary-scroll="true"]')).toBeNull();

    // The wide session-context column yields to the open drawer: jsdom does not
    // apply the container query, so the class tokens are the contract.
    const contextColumn = card.parentElement;
    expect(contextColumn).not.toBeNull();
    expect(contextColumn?.className).toContain("@min-[720px]:hidden");
    expect(contextColumn?.className).not.toContain("@min-[720px]:block");

    // With the card hidden, a second tab opens through the timeline delegation row.
    const subB = document.querySelector(
      '[data-subagent-delegation="sub-b"]',
    ) as HTMLElement | null;
    expect(subB).not.toBeNull();
    await user.click(
      within(subB as HTMLElement).getByRole("button", {
        name: "Expand delegation details",
      }),
    );
    await user.click(
      within(subB as HTMLElement).getByRole("button", { name: "Open trace" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    expect(
      within(panel).getByRole("tab", { name: "Check security" }),
    ).toHaveAttribute("aria-selected", "true");

    // Re-activating the first subagent from its timeline row reuses the tab (still 2 tabs).
    const subA = document.querySelector(
      '[data-subagent-delegation="sub-a"]',
    ) as HTMLElement | null;
    expect(subA).not.toBeNull();
    await user.click(
      within(subA as HTMLElement).getByRole("button", {
        name: "Expand delegation details",
      }),
    );
    await user.click(
      within(subA as HTMLElement).getByRole("button", { name: "Open trace" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    expect(
      within(panel).getByRole("tab", { name: "Audit routes" }),
    ).toHaveAttribute("aria-selected", "true");
  });

  it("opens tool call, spilled blob, and attachment tabs uniquely without duplicating", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    const blobSha = "a".repeat(64);
    const tool = makeToolCall({
      tool_call_id: "tool-cmd-1",
      title: "Run smoke suite",
      input: "pnpm verify",
      output_preview: "smoke ok",
      blob_sha256: blobSha,
    });
    const att = makeAttachment({
      attachment_id: "att-spec",
      name: "spec.md",
      mime_type: "text/markdown",
    });

    seedThread(
      client,
      {},
      {
        turns: [
          persistedTurn({
            user_message: {
              text: "check spec and run tests",
              attachments: [att.attachment_id],
            },
            assistant_message: "All checked",
            tool_calls: [tool],
            assistant_blob_sha256: blobSha,
          }),
        ],
        attachments: [att],
      },
    );
    client.http.getBlob = vi.fn(
      async () =>
        new Blob(["spilled full stdout line 1\n"], {
          type: "text/plain; charset=utf-8",
        }),
    );
    client.http.getAttachment = vi.fn(
      async () =>
        new Blob(["# Spec Document\n"], {
          type: "text/markdown; charset=utf-8",
        }),
    );

    renderApp(client);
    await openThread("Auth refactor");

    // 1. Open attachment in tab.
    await user.click(screen.getByRole("button", { name: /spec\.md/i }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "spec.md" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      await within(panel).findByText(/# Spec Document/),
    ).toBeInTheDocument();

    // 2. Open tool call details in tab from WorkLog row button.
    await user.click(screen.getByRole("button", { name: /Work log:/i }));
    await user.click(
      screen.getByRole("button", { name: "Open details for Run smoke suite" }),
    );
    expect(
      within(panel).getByRole("tab", { name: "Run smoke suite" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(within(panel).getByText("pnpm verify")).toBeInTheDocument();

    // 3. Open spilled blob in tab from timeline BlobOutput.
    await user.click(
      screen.getByRole("button", {
        name: /show full output|load full output/i,
      }),
    );
    await waitFor(() =>
      expect(within(panel).getAllByRole("tab")).toHaveLength(3),
    );
    expect(
      await within(panel).findByText(/spilled full stdout line 1/),
    ).toBeInTheDocument();

    // Re-clicking attachment in the timeline focuses the existing spec.md tab instead of opening a 4th tab.
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    await user.click(
      within(timeline).getByRole("button", { name: /spec\.md/i }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(3);
    expect(within(panel).getByRole("tab", { name: "spec.md" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("supports single close, middle-click close, right-click batch close, and Close panel", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });

    renderApp(client);
    await openThread("Auth refactor");

    // Open Review, Files, README.md, src/app.ts -> 4 tabs total.
    await user.click(screen.getByTestId("session-context-changes-open"));
    await user.click(screen.getByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await user.click(
      await within(panel).findByRole("button", { name: "README.md" }),
    );
    await user.click(within(panel).getByRole("tab", { name: "Files" }));
    await user.click(await within(panel).findByRole("button", { name: "src" }));
    await user.click(
      await within(panel).findByRole("button", { name: "app.ts" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(4);

    // Middle-click closes README.md without needing to activate it first.
    const readmeTab = within(panel).getByRole("tab", { name: "README.md" });
    fireEvent.mouseDown(readmeTab, { button: 1 });
    fireEvent(
      readmeTab,
      new MouseEvent("auxclick", {
        bubbles: true,
        cancelable: true,
        button: 1,
      }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(3);
    expect(within(panel).queryByRole("tab", { name: "README.md" })).toBeNull();

    // Right-click on Files -> "Close tabs to the right" closes app.ts.
    fireEvent.contextMenu(within(panel).getByRole("tab", { name: "Files" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "Close tabs to the right" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    expect(within(panel).queryByRole("tab", { name: "app.ts" })).toBeNull();

    // Right-click on Review -> "Close others" keeps only Review.
    fireEvent.contextMenu(within(panel).getByRole("tab", { name: "Review" }));
    await user.click(
      await screen.findByRole("menuitem", { name: "Close others" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(1);
    expect(within(panel).getByRole("tab", { name: "Review" })).toBeVisible();

    // Re-open Files then click Close button on Files tab -> returns to Review.
    await user.click(screen.getByRole("button", { name: "Files" }));
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
    await user.click(
      within(panel).getByRole("button", { name: "Close Files" }),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(1);

    // "Close panel" closes all remaining tabs and hides the panel.
    await user.click(
      within(panel).getByRole("button", { name: "Close panel" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
  });

  it("isolates tabs per thread in session and restores them from localStorage after reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const threadA = thread({
      thread_id: "thread-a",
      workspace_id: "ws-a",
      title: "Thread Alpha",
    });
    const threadB = thread({
      thread_id: "thread-b",
      workspace_id: "ws-b",
      title: "Thread Beta",
    });
    const scopeA = `thread:${client.hostId}:thread-a`;
    const scopeB = `thread:${client.hostId}:thread-b`;
    client.http.listThreads.mockResolvedValue([threadA, threadB]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ workspace_id: "ws-a" }),
      workspaceFixture({ workspace_id: "ws-b" }),
    ]);
    setupFilesClient(client);
    seedThread(client, threadA, {
      turns: [persistedTurn({ turn_id: "t-a", thread_id: "thread-a" })],
    });
    seedThread(client, threadB, {
      turns: [persistedTurn({ turn_id: "t-b", thread_id: "thread-b" })],
    });

    const firstRender = renderApp(client);
    await openThread("Thread Alpha");
    await user.click(screen.getByTestId("session-context-changes-open"));
    const panelA = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(panelA).getByRole("tab", { name: "Review" }),
    ).toBeInTheDocument();

    // Switch to Thread Beta -> has no open tabs so right panel hides automatically.
    await openThread("Thread Beta");
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );

    // Open Files on Thread Beta.
    await user.click(screen.getByRole("button", { name: "Files" }));
    const panelB = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panelB).getAllByRole("tab")).toHaveLength(1);
    expect(within(panelB).getByRole("tab", { name: "Files" })).toBeVisible();

    await waitFor(() => {
      const stored = storedScopes();
      expect(stored[scopeA]?.tabs.map((tab) => tab.kind)).toEqual(["diff"]);
      expect(stored[scopeB]?.tabs.map((tab) => tab.kind)).toEqual(["files"]);
    });

    // Switch back to Thread Alpha -> Review tab is remembered in memory.
    await openThread("Thread Alpha");
    const restoredPanelA = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(restoredPanelA).getAllByRole("tab")).toHaveLength(1);
    expect(
      within(restoredPanelA).getByRole("tab", { name: "Review" }),
    ).toBeVisible();

    // Simulate reload (unmount + remount): each thread's tabs restore from storage.
    firstRender.unmount();
    renderApp(client);
    await openThread("Thread Alpha");
    const reloadedPanelA = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(reloadedPanelA).getAllByRole("tab")).toHaveLength(1);
    expect(
      within(reloadedPanelA).getByRole("tab", { name: "Review" }),
    ).toHaveAttribute("aria-selected", "true");

    await openThread("Thread Beta");
    await waitFor(() => {
      const panel = screen.getByRole("region", { name: "Workbench panel" });
      expect(within(panel).getAllByRole("tab")).toHaveLength(1);
      expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
        "aria-selected",
        "true",
      );
    });
  });

  it("removes a stored scope when its last tab closes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    const threadA = thread({
      thread_id: "thread-a",
      workspace_id: "ws-a",
      title: "Thread Alpha",
    });
    const threadB = thread({
      thread_id: "thread-b",
      workspace_id: "ws-b",
      title: "Thread Beta",
    });
    const scopeA = `thread:${client.hostId}:thread-a`;
    const scopeB = `thread:${client.hostId}:thread-b`;
    client.http.listThreads.mockResolvedValue([threadA, threadB]);
    client.http.listWorkspaces.mockResolvedValue([
      workspaceFixture({ workspace_id: "ws-a" }),
      workspaceFixture({ workspace_id: "ws-b" }),
    ]);
    setupFilesClient(client);
    seedThread(client, threadA, {
      turns: [persistedTurn({ turn_id: "t-a", thread_id: "thread-a" })],
    });
    seedThread(client, threadB, {
      turns: [persistedTurn({ turn_id: "t-b", thread_id: "thread-b" })],
    });

    renderApp(client);
    await openThread("Thread Alpha");
    await user.click(screen.getByTestId("session-context-changes-open"));
    await screen.findByRole("region", { name: "Workbench panel" });

    await openThread("Thread Beta");
    await user.click(screen.getByRole("button", { name: "Files" }));
    await screen.findByRole("region", { name: "Workbench panel" });

    await waitFor(() => {
      const stored = storedScopes();
      expect(stored[scopeA]).toBeDefined();
      expect(stored[scopeB]).toBeDefined();
    });

    // Closing Thread Alpha's sole tab removes only its scope entry.
    await openThread("Thread Alpha");
    await waitFor(() =>
      expect(
        within(
          screen.getByRole("region", { name: "Workbench panel" }),
        ).getByRole("tab", { name: "Review" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    await user.click(
      within(screen.getByRole("region", { name: "Workbench panel" })).getByRole(
        "button",
        { name: "Close Review" },
      ),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    await waitFor(() => {
      const stored = storedScopes();
      expect(stored[scopeA]).toBeUndefined();
      expect(stored[scopeB]?.tabs.map((tab) => tab.kind)).toEqual(["files"]);
    });
  });

  it("recovers from corrupt storage and drops unknown, malformed, and payload-bearing tabs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const scope = `thread:${client.hostId}:thread-1`;

    localStorage.setItem(WORKBENCH_TABS_STORAGE_KEY, "{not-json");
    const firstRender = renderApp(client);
    await openThread("Auth refactor");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(screen.getByTestId("session-context-changes-open"));
    await screen.findByRole("region", { name: "Workbench panel" });
    await waitFor(() => {
      expect(storedScopes()[scope]?.tabs.map((tab) => tab.kind)).toEqual([
        "diff",
      ]);
    });

    firstRender.unmount();
    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [scope]: {
          tabs: [
            {
              id: "subagent:thread-1:sub-1",
              kind: "subagent",
              threadId: "thread-1",
              subagentId: "sub-1",
              title: "Sub",
            },
            { id: "bad-kind", kind: "mystery", title: "Bad" },
            { id: "bad-diff", kind: "diff", title: "Review" },
            {
              id: "bad-file",
              kind: "file",
              scope: "galaxy",
              scopeId: "ws-1",
              path: "app.ts",
              title: "app.ts",
            },
            null,
            "not-a-tab",
            {
              id: "tool:thread-1:t1",
              kind: "tool",
              threadId: "thread-1",
              toolCallId: "t1",
              title: "Run tests",
              tool: { input: "token=secret-token" },
            },
            {
              id: "files:workspace:ws-1",
              kind: "files",
              scope: "workspace",
              scopeId: "ws-1",
              title: "Files",
              token: "secret-token",
            },
          ],
          activeTabId: "missing-tab",
        },
      }),
    );

    renderApp(client);
    await openThread("Auth refactor");
    const restored = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(restored).getAllByRole("tab")).toHaveLength(3);
    expect(within(restored).getByRole("tab", { name: "Sub" })).toBeVisible();
    expect(
      within(restored).getByRole("tab", { name: "Run tests" }),
    ).toBeVisible();
    expect(
      within(restored).getByRole("tab", { name: "Files" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(within(restored).queryByRole("tab", { name: "Bad" })).toBeNull();

    await waitFor(() => {
      const raw = localStorage.getItem(WORKBENCH_TABS_STORAGE_KEY) ?? "";
      expect(raw).not.toContain("secret-token");
      expect(raw).not.toContain("mystery");
      expect(storedScopes()[scope]).toEqual({
        tabs: [
          {
            id: "subagent:thread-1:sub-1",
            kind: "subagent",
            threadId: "thread-1",
            subagentId: "sub-1",
            title: "Sub",
          },
          {
            id: "tool:thread-1:t1",
            kind: "tool",
            threadId: "thread-1",
            toolCallId: "t1",
            title: "Run tests",
          },
          {
            id: "files:workspace:ws-1",
            kind: "files",
            scope: "workspace",
            scopeId: "ws-1",
            title: "Files",
          },
        ],
        activeTabId: "files:workspace:ws-1",
      });
    });
  });

  it("persists browser tabs in localStorage and restores their fields after reload", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const proj = project();
    const currentThread = thread({
      thread_id: "thread-1",
      project_id: proj.project_id,
      title: "Auth refactor",
    });
    const scope = `thread:${client.hostId}:thread-1`;
    client.http.listProjects.mockResolvedValue([proj]);
    client.http.listThreads.mockResolvedValue([currentThread]);
    setupFilesClient(client);
    seedThread(client, currentThread, { turns: [persistedTurn()] });

    const firstRender = renderApp(client);
    await openThread("Auth refactor");

    await user.click(screen.getByTestId("session-context-shortcut-browser"));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(panel).getByRole("tab", { name: "Browser · braid" }),
    ).toHaveAttribute("aria-selected", "true");

    await waitFor(() => {
      const state = storedScopes()[scope];
      expect(state?.tabs).toHaveLength(1);
      const tab = state?.tabs[0];
      expect(tab).toMatchObject({
        kind: "browser",
        sessionId: null,
        title: "Browser · braid",
        projectId: "proj-1",
        threadId: "thread-1",
      });
      expect(tab?.id).toMatch(/^browser:pending:/);
      expect(state?.activeTabId).toBe(tab?.id);
    });
    const browserId = storedScopes()[scope]?.tabs[0]?.id as string;
    expect(browserId).toMatch(/^browser:pending:/);

    // Simulate reload (unmount + remount): the pending browser tab restores with all fields intact.
    firstRender.unmount();
    renderApp(client);
    await openThread("Auth refactor");

    const restoredPanel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(restoredPanel).getAllByRole("tab")).toHaveLength(1);
    expect(
      within(restoredPanel).getByRole("tab", { name: "Browser · braid" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      restoredPanel.querySelector(`[data-workbench-tab-id="${browserId}"]`),
    ).toHaveAttribute("data-workbench-tab-kind", "browser");

    await waitFor(() => {
      expect(storedScopes()[scope]).toEqual({
        tabs: [
          {
            id: browserId,
            kind: "browser",
            sessionId: null,
            title: "Browser · braid",
            projectId: "proj-1",
            threadId: "thread-1",
          },
        ],
        activeTabId: browserId,
      });
    });
  });

  it("sanitizes stored browser tabs by truncating long titles, stripping unknown fields, and dropping malformed entries", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const scope = `thread:${client.hostId}:thread-1`;
    const primaryId = `browser:${scope}`;
    const secondaryId = `browser:${scope}:null-scope`;
    const truncatedTitle = "B".repeat(MAX_BROWSER_TAB_TITLE_LENGTH);

    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [scope]: {
          tabs: [
            {
              id: primaryId,
              kind: "browser",
              sessionId: "session-1",
              title: `  ${"B".repeat(MAX_BROWSER_TAB_TITLE_LENGTH + 30)}  `,
              projectId: "proj-1",
              threadId: "thread-1",
              faviconUrl: "  https://cdn.example.com/favicon.ico  ",
              agent: true,
              token: "secret-browser-token",
              cookies: [{ name: "sid", value: "leak" }],
              payload: { raw: "should-not-persist" },
            },
            {
              id: secondaryId,
              kind: "browser",
              sessionId: null,
              title: "Docs",
              projectId: null,
              threadId: 12345,
              faviconUrl: "javascript:alert(1)",
              favicon: "https://docs.example.com/favicon.ico",
              agent: "yes",
              extra: "dirty-extra",
            },
            {
              id: "browser:legacy-no-session",
              kind: "browser",
              title: "Legacy browser tab",
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: "browser:bad-session",
              kind: "browser",
              sessionId: "",
              title: "Bad session",
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              kind: "browser",
              title: "Missing id",
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: "",
              kind: "browser",
              sessionId: null,
              title: "Empty id",
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: "browser:missing-title",
              kind: "browser",
              sessionId: null,
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: "browser:blank-title",
              kind: "browser",
              sessionId: null,
              title: "   \t\n  ",
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: "browser:bad-title",
              kind: "browser",
              sessionId: null,
              title: 42,
              projectId: "proj-1",
              threadId: "thread-1",
            },
            {
              id: filesTabId("workspace", "ws-1"),
              kind: "files",
              scope: "workspace",
              scopeId: "ws-1",
              title: "Files",
            },
          ],
          activeTabId: "browser:missing",
        },
      }),
    );

    renderApp(client);
    await openThread("Auth refactor");

    const restored = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(restored).getAllByRole("tab")).toHaveLength(3);
    const restoredPrimary = restored.querySelector(
      `[data-workbench-tab-id="${primaryId}"]`,
    ) as HTMLElement;
    expect(restoredPrimary).toHaveTextContent(truncatedTitle);
    expect(
      within(restoredPrimary).queryByTestId("browser-tab-agent"),
    ).not.toBeInTheDocument();
    const favicon = within(restoredPrimary).getByTestId("browser-tab-favicon");
    expect(favicon).toHaveAttribute(
      "src",
      "https://cdn.example.com/favicon.ico",
    );
    fireEvent.error(favicon);
    expect(
      within(restoredPrimary).queryByTestId("browser-tab-favicon"),
    ).not.toBeInTheDocument();
    expect(
      within(restoredPrimary).getByTestId("browser-tab-favicon-fallback"),
    ).toBeInTheDocument();
    expect(within(restored).getByRole("tab", { name: "Docs" })).toBeVisible();
    expect(
      within(
        restored.querySelector(
          `[data-workbench-tab-id="${secondaryId}"]`,
        ) as HTMLElement,
      ).getByTestId("browser-tab-favicon-fallback"),
    ).toBeInTheDocument();
    expect(
      within(restored).getByRole("tab", { name: "Files" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(restored).queryByRole("tab", { name: "Missing id" }),
    ).toBeNull();
    expect(
      within(restored).queryByRole("tab", { name: "Empty id" }),
    ).toBeNull();
    expect(
      within(restored).queryByRole("tab", { name: "Legacy browser tab" }),
    ).toBeNull();
    expect(
      within(restored).queryByRole("tab", { name: "Bad session" }),
    ).toBeNull();

    await waitFor(() => {
      const raw = localStorage.getItem(WORKBENCH_TABS_STORAGE_KEY) ?? "";
      expect(raw).not.toContain("secret-browser-token");
      expect(raw).not.toContain("leak");
      expect(raw).not.toContain("should-not-persist");
      expect(raw).not.toContain("dirty-extra");
      expect(raw).not.toContain("javascript:alert(1)");
      expect(raw).not.toContain('"favicon"');
      expect(raw).not.toContain("Missing id");
      expect(raw).not.toContain("Empty id");
      expect(raw).not.toContain("Legacy browser tab");
      expect(raw).not.toContain("browser:legacy-no-session");
      expect(raw).not.toContain("Bad session");
      expect(raw).not.toContain("browser:bad-session");
      expect(raw).not.toContain("browser:missing-title");
      expect(raw).not.toContain("browser:blank-title");
      expect(raw).not.toContain("browser:bad-title");
      expect(storedScopes()[scope]).toEqual({
        tabs: [
          {
            id: primaryId,
            kind: "browser",
            sessionId: "session-1",
            title: truncatedTitle,
            projectId: "proj-1",
            threadId: "thread-1",
            faviconUrl: "https://cdn.example.com/favicon.ico",
            agent: true,
          },
          {
            id: secondaryId,
            kind: "browser",
            sessionId: null,
            title: "Docs",
            projectId: null,
          },
          {
            id: filesTabId("workspace", "ws-1"),
            kind: "files",
            scope: "workspace",
            scopeId: "ws-1",
            title: "Files",
          },
        ],
        activeTabId: filesTabId("workspace", "ws-1"),
      });
    });
  });

  it("bounds restored tabs per scope and keeps the active tab surviving", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const scope = `thread:${client.hostId}:thread-1`;
    const totalTabs = MAX_WORKBENCH_TABS_PER_SCOPE + 4;
    const tabs = Array.from({ length: totalTabs }, (_, index) => ({
      id: fileTabId("workspace", "ws-1", `file-${index}.ts`),
      kind: "file" as const,
      scope: "workspace" as const,
      scopeId: "ws-1",
      path: `file-${index}.ts`,
      title: `file-${index}.ts`,
    }));
    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [scope]: { tabs, activeTabId: tabs[0].id },
      }),
    );

    renderApp(client);
    await openThread("Auth refactor");
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getAllByRole("tab")).toHaveLength(
      MAX_WORKBENCH_TABS_PER_SCOPE,
    );
    expect(
      within(panel).getByRole("tab", { name: `file-${totalTabs - 1}.ts` }),
    ).toHaveAttribute("aria-selected", "true");
    await waitFor(() => {
      const stored = storedScopes()[scope];
      expect(stored?.tabs).toHaveLength(MAX_WORKBENCH_TABS_PER_SCOPE);
      expect(stored?.tabs[0].id).toBe(
        tabs[totalTabs - MAX_WORKBENCH_TABS_PER_SCOPE].id,
      );
      expect(stored?.activeTabId).toBe(tabs[totalTabs - 1].id);
    });
  });

  it("bounds open tabs in memory when opening a new tab on a full scope", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const scope = `thread:${client.hostId}:thread-1`;
    const tabs = Array.from(
      { length: MAX_WORKBENCH_TABS_PER_SCOPE },
      (_, index) => ({
        id: fileTabId("workspace", "ws-1", `file-${index}.ts`),
        kind: "file" as const,
        scope: "workspace" as const,
        scopeId: "ws-1",
        path: `file-${index}.ts`,
        title: `file-${index}.ts`,
      }),
    );
    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [scope]: { tabs, activeTabId: tabs[tabs.length - 1].id },
      }),
    );

    renderApp(client);
    await openThread("Auth refactor");
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getAllByRole("tab")).toHaveLength(
      MAX_WORKBENCH_TABS_PER_SCOPE,
    );

    await user.click(screen.getByRole("button", { name: "Files" }));
    await waitFor(() =>
      expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    expect(within(panel).getAllByRole("tab")).toHaveLength(
      MAX_WORKBENCH_TABS_PER_SCOPE,
    );
    expect(within(panel).queryByRole("tab", { name: "file-0.ts" })).toBeNull();
    expect(
      within(panel).getByRole("tab", { name: "file-1.ts" }),
    ).toBeInTheDocument();
    await waitFor(() => {
      const stored = storedScopes()[scope];
      expect(stored?.tabs).toHaveLength(MAX_WORKBENCH_TABS_PER_SCOPE);
      expect(stored?.tabs[0]?.id).toBe(tabs[1]?.id);
      expect(stored?.activeTabId).toBe(filesTabId("workspace", "ws-1"));
    });
  });

  it("bounds stored scopes, drops malformed scopes, and ignores oversized storage", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const scope = `thread:${client.hostId}:thread-1`;
    const ghostCount = MAX_WORKBENCH_TAB_SCOPES + 2;
    const stored: Record<string, unknown> = {};
    for (let index = 0; index < ghostCount; index += 1) {
      stored[`thread:${client.hostId}:ghost-${index}`] = {
        tabs: [
          {
            id: filesTabId("workspace", `ghost-${index}`),
            kind: "files",
            scope: "workspace",
            scopeId: `ghost-${index}`,
            title: "Files",
          },
        ],
        activeTabId: filesTabId("workspace", `ghost-${index}`),
      };
    }
    stored[`thread:${client.hostId}:broken`] = {
      tabs: "not-an-array",
      activeTabId: null,
    };
    stored["bad:key"] = {
      tabs: [],
      activeTabId: null,
    };
    stored[scope] = {
      tabs: [
        {
          id: diffTabId("ws-1"),
          kind: "diff",
          workspaceId: "ws-1",
          title: "Review",
        },
      ],
      activeTabId: diffTabId("ws-1"),
    };
    localStorage.setItem(WORKBENCH_TABS_STORAGE_KEY, JSON.stringify(stored));

    const firstRender = renderApp(client);
    await openThread("Auth refactor");
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "Review" })).toBeVisible();
    await waitFor(() => {
      const keys = Object.keys(storedScopes());
      expect(keys.length).toBeLessThanOrEqual(MAX_WORKBENCH_TAB_SCOPES);
      expect(keys).toContain(scope);
      expect(keys).not.toContain(`thread:${client.hostId}:broken`);
      expect(keys).not.toContain("bad:key");
    });

    firstRender.unmount();
    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [scope]: {
          tabs: [
            {
              id: diffTabId("ws-1"),
              kind: "diff",
              workspaceId: "ws-1",
              title: "x".repeat(MAX_WORKBENCH_TABS_STORAGE_BYTES),
            },
          ],
          activeTabId: diffTabId("ws-1"),
        },
      }),
    );
    renderApp(client);
    await openThread("Auth refactor");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await waitFor(() =>
      expect(localStorage.getItem(WORKBENCH_TABS_STORAGE_KEY)).toBeNull(),
    );
  });

  it("isolates restored tabs per host and scope, including drafts", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });
    const localScope = `thread:${client.hostId}:thread-1`;
    const remoteScope = "thread:remote-host:thread-1";
    const draftScope = `draft:${client.hostId}:proj-1`;
    localStorage.setItem(
      WORKBENCH_TABS_STORAGE_KEY,
      JSON.stringify({
        [localScope]: {
          tabs: [
            {
              id: diffTabId("ws-1"),
              kind: "diff",
              workspaceId: "ws-1",
              title: "Review",
            },
          ],
          activeTabId: diffTabId("ws-1"),
        },
        [remoteScope]: {
          tabs: [
            {
              id: filesTabId("workspace", "ws-remote"),
              kind: "files",
              scope: "workspace",
              scopeId: "ws-remote",
              title: "Files",
            },
          ],
          activeTabId: filesTabId("workspace", "ws-remote"),
        },
        [draftScope]: {
          tabs: [
            {
              id: filesTabId("project", "proj-1"),
              kind: "files",
              scope: "project",
              scopeId: "proj-1",
              title: "Files",
            },
          ],
          activeTabId: filesTabId("project", "proj-1"),
        },
      }),
    );

    renderApp(client);
    // The fresh mount lands on the project draft; only its scope restores.
    await waitFor(() => {
      const draftPanel = screen.getByRole("region", {
        name: "Workbench panel",
      });
      expect(within(draftPanel).getAllByRole("tab")).toHaveLength(1);
      expect(
        within(draftPanel).getByRole("tab", { name: "Files" }),
      ).toHaveAttribute("aria-selected", "true");
    });

    await openThread("Auth refactor");
    await waitFor(() => {
      const panel = screen.getByRole("region", {
        name: "Workbench panel",
      });
      expect(within(panel).getAllByRole("tab")).toHaveLength(1);
      expect(
        within(panel).getByRole("tab", { name: "Review" }),
      ).toHaveAttribute("aria-selected", "true");
      expect(within(panel).queryByRole("tab", { name: "Files" })).toBeNull();
    });

    const stored = storedScopes();
    expect(stored[remoteScope]?.tabs.map((tab) => tab.id)).toEqual([
      filesTabId("workspace", "ws-remote"),
    ]);
    expect(stored[draftScope]?.tabs.map((tab) => tab.id)).toEqual([
      filesTabId("project", "proj-1"),
    ]);
  });

  it("supports subagent tabs on No Project threads while hiding Review and Files", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const scratch = noProjectProject();
    const scratchThread = thread({
      thread_id: "thread-scratch",
      project_id: NO_PROJECT_ID,
      workspace_id: "ws-scratch",
      title: "Scratchpad run",
    });
    client.http.listProjects.mockResolvedValue([scratch]);
    client.http.listThreads.mockResolvedValue([scratchThread]);
    client.http.listWorkspaces.mockResolvedValue([]);

    const run = subagentRun({
      subagent_id: "sub-scratch",
      thread_id: "thread-scratch",
      title: "Summarize RFC",
      status: "completed",
      result_preview: "RFC summarized",
    });
    client.subagentHistories["sub-scratch"] = subagentHistoryResult(run, [
      subagentItem(1, { text: "RFC notes" }),
    ]);
    seedThread(client, scratchThread, {
      turns: [
        persistedTurn({
          turn_id: "t-s",
          thread_id: "thread-scratch",
          assistant_message: "Here is the summary",
        }),
      ],
      subagents: [
        subagentSummary({
          subagent_id: "sub-scratch",
          thread_id: "thread-scratch",
          title: "Summarize RFC",
          status: "completed",
          result_preview: "RFC summarized",
        }),
      ],
    });

    renderApp(client);
    await openThread("Scratchpad run");

    // No Project threads do not expose Review or Files header buttons.
    expect(screen.queryByRole("button", { name: "Review" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Files" })).toBeNull();

    // Clicking a subagent in the session card still opens the dynamic right panel cleanly.
    const history = await waitFor(() => {
      const toggle = document.querySelector(
        "[data-session-context-history-toggle]",
      );
      expect(toggle, "history toggle").not.toBeNull();
      return toggle as HTMLElement;
    });
    await user.click(history);
    await user.click(
      within(screen.getByTestId("session-context-panel")).getByRole("button", {
        name: /Summarize RFC/i,
      }),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(panel).getByRole("tab", { name: "Summarize RFC" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      panel.querySelector(
        '[data-workbench-tab-id="subagent:thread-scratch:sub-scratch"]',
      ),
    ).not.toBeNull();
    expect(screen.getByText("Here is the summary")).toBeInTheDocument();
  });

  it("supports D/F shortcuts when panel is open and omits removed Terminal, Quick actions, and Approval inbox entries", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    setupFilesClient(client);
    seedThread(client, {}, { turns: [persistedTurn()] });

    renderApp(client);
    await openThread("Auth refactor");

    // Command palette has neither Terminal, Quick actions, nor Open approvals.
    fireEvent.keyDown(document, { key: "k", metaKey: true });
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    expect(
      within(palette).queryByRole("option", { name: /terminal/i }),
    ).toBeNull();
    expect(
      within(palette).queryByRole("option", { name: /quick actions/i }),
    ).toBeNull();
    expect(
      within(palette).queryByRole("option", { name: /open approvals/i }),
    ).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });

    // Open Review, then press F -> opens Files tab; press D -> activates Review; T/Q do nothing.
    await user.click(screen.getByTestId("session-context-changes-open"));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    fireEvent.keyDown(document, { key: "f" });
    await waitFor(() =>
      expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    fireEvent.keyDown(document, { key: "d" });
    await waitFor(() =>
      expect(
        within(panel).getByRole("tab", { name: "Review" }),
      ).toHaveAttribute("aria-selected", "true"),
    );
    fireEvent.keyDown(document, { key: "t" });
    fireEvent.keyDown(document, { key: "q" });
    expect(within(panel).getAllByRole("tab")).toHaveLength(2);
  });
});

describe("workbench browser tab identity", () => {
  it("renders a site favicon, retries a changed URL after an error, and never shows an Agent badge", () => {
    const client = { http: {} } as ReviewClient;
    const initialTab: WorkbenchTab = {
      id: "browser:session-1",
      kind: "browser",
      sessionId: "session-1",
      title: "Docs",
      faviconUrl: "https://docs.example.com/favicon.ico",
      agent: true,
    };
    const { rerender } = render(
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[initialTab]}
          activeTabId={initialTab.id}
          client={client}
        />
      </I18nProvider>,
    );
    const tab = screen.getByRole("tab", { name: "Docs" });
    expect(
      within(tab).queryByTestId("browser-tab-agent"),
    ).not.toBeInTheDocument();
    const image = within(tab).getByTestId("browser-tab-favicon");
    expect(image).toHaveAttribute(
      "src",
      "https://docs.example.com/favicon.ico",
    );

    fireEvent.error(image);
    expect(
      within(tab).queryByTestId("browser-tab-favicon"),
    ).not.toBeInTheDocument();
    expect(
      within(tab).getByTestId("browser-tab-favicon-fallback"),
    ).toBeInTheDocument();

    const nextTab: WorkbenchTab = {
      ...initialTab,
      faviconUrl: "https://cdn.example.com/new-icon.ico",
    };
    rerender(
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[nextTab]}
          activeTabId={nextTab.id}
          client={client}
        />
      </I18nProvider>,
    );
    const nextImage = within(
      screen.getByRole("tab", { name: "Docs" }),
    ).getByTestId("browser-tab-favicon");
    expect(nextImage).toHaveAttribute(
      "src",
      "https://cdn.example.com/new-icon.ico",
    );
  });
});

describe("browser tab favicon state", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("updates, clears, resolves and persists browser tab favicons", async () => {
    const proj = project();
    const currentThread = thread({
      thread_id: "thread-1",
      project_id: proj.project_id,
      title: "Auth refactor",
    });
    let latest: ReviewDrawer | null = null;

    function Harness() {
      const drawer = useReviewDrawer({
        client: { http: {} },
        toolPage: null,
        selectedThread: currentThread,
        selectedProjectId: proj.project_id,
        workspace: null,
        knownProjects: [proj],
        drawerSizeForRegion: () => null,
        drawerPanelRef: { current: null },
      });
      latest = drawer;
      return null;
    }

    const hook = () => {
      if (!latest) {
        throw new Error("review drawer hook is not ready");
      }
      return latest;
    };

    const first = render(<Harness />);
    const scope = "thread:local:thread-1";
    let pendingId = "";
    act(() => {
      pendingId = hook().openBrowserTab({
        projectId: proj.project_id,
        threadId: "thread-1",
        title: "Docs",
      });
    });
    expect(pendingId).toMatch(/^browser:pending:/);
    const faviconOf = (tabId = pendingId) => {
      const tab = hook().tabs.find((candidate) => candidate.id === tabId);
      return tab?.kind === "browser" ? (tab.faviconUrl ?? null) : null;
    };

    act(() => {
      hook().setBrowserTabFavicon(
        pendingId,
        "  https://docs.example.com/favicon.ico  ",
      );
    });
    expect(faviconOf()).toBe("https://docs.example.com/favicon.ico");
    await waitFor(() =>
      expect(
        storedScopes()[scope]?.tabs.find((tab) => tab.id === pendingId),
      ).toMatchObject({
        kind: "browser",
        faviconUrl: "https://docs.example.com/favicon.ico",
      }),
    );

    let subagentId = "";
    act(() => {
      hook().openSubagent("sub-1", "Subagent");
      subagentId = subagentTabId("thread-1", "sub-1");
    });
    act(() => {
      hook().setBrowserTabFavicon(
        subagentId,
        "https://ignored.example.com/icon.png",
      );
    });
    const subagentTab = hook().tabs.find((tab) => tab.id === subagentId);
    expect(subagentTab && "faviconUrl" in subagentTab).toBe(false);
    expect(faviconOf()).toBe("https://docs.example.com/favicon.ico");

    act(() => {
      hook().setBrowserTabFavicon(pendingId, null);
    });
    expect(faviconOf()).toBeNull();
    const clearedTab = hook().tabs.find((tab) => tab.id === pendingId);
    expect(clearedTab && "faviconUrl" in clearedTab).toBe(false);

    act(() => {
      hook().setBrowserTabFavicon(
        pendingId,
        "https://docs.example.com/favicon.ico",
      );
    });
    act(() => {
      hook().setBrowserTabFavicon(pendingId, "javascript:alert(1)");
    });
    expect(faviconOf()).toBeNull();

    act(() => {
      hook().resolveBrowserSession(
        pendingId,
        browserSessionFixture({
          session_id: "session-1",
          title: "Resolved Docs",
          favicon_url: "https://resolved.example.com/icon.png",
        }),
      );
    });
    expect(faviconOf()).toBe("https://resolved.example.com/icon.png");

    act(() => {
      hook().resolveBrowserSession(
        pendingId,
        browserSessionFixture({
          session_id: "session-1",
          title: "Renamed Docs",
          favicon_url: null,
        }),
      );
    });
    expect(faviconOf()).toBe("https://resolved.example.com/icon.png");

    let secondId = "";
    act(() => {
      secondId = hook().openBrowserTab({ title: "Second" });
    });
    act(() => {
      hook().resolveBrowserSession(
        secondId,
        browserSessionFixture({
          session_id: "session-1",
          title: "Resolved Again",
          favicon_url: "https://other.example.com/icon.png",
        }),
      );
    });
    expect(hook().tabs.some((tab) => tab.id === secondId)).toBe(false);
    expect(faviconOf()).toBe("https://resolved.example.com/icon.png");
    expect(hook().tabs.find((tab) => tab.id === pendingId)?.title).toBe(
      "Renamed Docs",
    );

    await waitFor(() =>
      expect(
        storedScopes()[scope]?.tabs.find((tab) => tab.id === pendingId),
      ).toMatchObject({
        kind: "browser",
        title: "Renamed Docs",
        faviconUrl: "https://resolved.example.com/icon.png",
      }),
    );

    first.unmount();
    render(<Harness />);
    expect(faviconOf()).toBe("https://resolved.example.com/icon.png");
  });
});

describe("workbench tab localization", () => {
  it("retranslates open Review and Files tab labels when the language switches", () => {
    const tabs: WorkbenchTab[] = [
      { id: "diff:ws-1", kind: "diff", workspaceId: "ws-1", title: "Review" },
      {
        id: "files:workspace:ws-1",
        kind: "files",
        scope: "workspace",
        scopeId: "ws-1",
        title: "Files",
      },
    ];
    const client = { http: {} } as ReviewClient;

    function Harness() {
      const [language, setLanguage] = useState<Language>("en");
      return (
        <I18nProvider language={language} onLanguageChange={setLanguage}>
          <button type="button" onClick={() => setLanguage("zh")}>
            Switch language
          </button>
          <WorkbenchPanel
            open
            tabs={tabs}
            activeTabId={tabs[0]?.id ?? null}
            client={client}
          />
        </I18nProvider>
      );
    }

    render(<Harness />);
    expect(screen.getByRole("tab", { name: "Review" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Files" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Switch language" }));
    expect(screen.getByRole("tab", { name: "审查" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "文件" })).toBeInTheDocument();
  });

  it("retranslates a default-titled blob tab while keeping custom blob titles", () => {
    const tabs: WorkbenchTab[] = [
      {
        id: "blob:thread-1:default",
        kind: "blob",
        threadId: "thread-1",
        sha256: "a".repeat(64),
        title: "Output",
        defaultTitle: true,
      },
      {
        id: "blob:thread-1:custom",
        kind: "blob",
        threadId: "thread-1",
        sha256: "b".repeat(64),
        title: "Custom log",
        defaultTitle: false,
      },
    ];
    const client = { http: {} } as ReviewClient;

    function Harness() {
      const [language, setLanguage] = useState<Language>("en");
      return (
        <I18nProvider language={language} onLanguageChange={setLanguage}>
          <button type="button" onClick={() => setLanguage("zh")}>
            Switch language
          </button>
          <WorkbenchPanel
            open
            tabs={tabs}
            activeTabId={tabs[0]?.id ?? null}
            client={client}
          />
        </I18nProvider>
      );
    }

    render(<Harness />);
    expect(screen.getByRole("tab", { name: "Output" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Custom log" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Switch language" }));
    expect(screen.getByRole("tab", { name: "输出" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Custom log" })).toBeInTheDocument();
  });
});

function pluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    qualified_key: "braid.workspace-notes",
    id: "workspace-notes",
    publisher: "braid",
    name: "Workspace Notes",
    description: "Per-workspace notes panel.",
    version: "1.0.0",
    latest_version: null,
    latest_content_hash: null,
    previous_version: null,
    execution: "sandboxed-ui",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["notes"],
    content_hash: "hash-notes",
    access_growth: false,
    capabilities: ["workspace:read"],
    contributes: {
      panels: [
        {
          id: "notes",
          title: "Workspace Notes",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings: [],
      settings_sections: [],
      composer_mentions: [],
      commands: [],
      mcp_servers: [],
      agents: [],
      skills: [],
    },
    source: { kind: "catalog", location: "braid.workspace-notes" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

describe("workbench plugin panel revision forwarding", () => {
  it("refetches an open plugin panel when pluginRevision changes", async () => {
    const client = { http: {} } as ReviewClient;
    const tab: WorkbenchTab = {
      id: "plugin_panel:braid.workspace-notes:notes",
      kind: "plugin_panel",
      pluginKey: "braid.workspace-notes",
      panelId: "notes",
      title: "Workspace Notes",
    };
    let renderCount = 0;
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => {
        renderCount += 1;
        return {
          title: "Workspace Notes",
          nodes: [
            {
              kind: "text",
              text: `Plugin panel body ${renderCount}`,
              children: [],
            },
          ],
          updated_at: renderCount,
        };
      },
    );
    const invokePluginPanelAction = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request: PluginPanelActionRequest,
      ): Promise<PluginPanelActionResponse> => ({
        ok: true,
        message: null,
        nodes: null,
        close_dialog: false,
      }),
    );
    const pluginPanelClient = { renderPluginPanel, invokePluginPanelAction };
    const renderPanel = (pluginRevision: number) => (
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[tab]}
          activeTabId={tab.id}
          client={client}
          pluginPanelClient={pluginPanelClient}
          pluginRevision={pluginRevision}
        />
      </I18nProvider>
    );

    const view = render(renderPanel(1));
    expect(await screen.findByText("Plugin panel body 1")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "braid.workspace-notes",
      "notes",
      {
        thread_id: null,
        project_id: null,
        surface: null,
        scope: null,
        locale: "en",
        tab: null,
      },
    );

    view.rerender(renderPanel(2));
    await waitFor(() => expect(renderPluginPanel).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("Plugin panel body 2")).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "braid.workspace-notes",
      "notes",
      {
        thread_id: null,
        project_id: null,
        surface: null,
        scope: null,
        locale: "en",
        tab: null,
      },
    );
  });
});

describe("generic plugin_panel tab hot-plug cleanup", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("closes plugin_panel tabs when the plugin is disabled or removed, keeping unrelated tabs", async () => {
    const proj = project();
    const currentThread = thread({
      thread_id: "thread-1",
      project_id: proj.project_id,
      title: "Auth refactor",
    });
    const active = pluginSummary();
    const disabled = pluginSummary({ enabled: false, status: "disabled" });
    const scope = "thread:local:thread-1";
    let latest: ReviewDrawer | null = null;

    function Harness({ plugins }: { plugins?: readonly PluginSummary[] }) {
      const drawer = useReviewDrawer({
        client: { http: {} },
        toolPage: null,
        selectedThread: currentThread,
        selectedProjectId: proj.project_id,
        workspace: null,
        knownProjects: [proj],
        plugins,
        drawerSizeForRegion: () => null,
        drawerPanelRef: { current: null },
      });
      latest = drawer;
      return null;
    }
    const hook = () => {
      if (!latest) {
        throw new Error("review drawer hook is not ready");
      }
      return latest;
    };

    const view = render(<Harness />);
    act(() => {
      hook().openPluginPanel(
        "braid.workspace-notes",
        "notes",
        "Workspace Notes",
      );
      hook().openSubagent("sub-1", "Subagent");
    });
    const kinds = () => hook().tabs.map((tab) => tab.kind);
    expect(kinds()).toEqual(["plugin_panel", "subagent"]);

    // Without a loaded plugin list, plugin_panel tabs are preserved.
    view.rerender(<Harness />);
    expect(kinds()).toEqual(["plugin_panel", "subagent"]);

    // An active plugin keeps its panel tab open.
    view.rerender(<Harness plugins={[active]} />);
    expect(kinds()).toEqual(["plugin_panel", "subagent"]);

    // Disabling the plugin closes only its plugin_panel tab.
    view.rerender(<Harness plugins={[disabled]} />);
    await waitFor(() => expect(kinds()).toEqual(["subagent"]));
    await waitFor(() => {
      expect(storedScopes()[scope]?.tabs.map((tab) => tab.kind)).toEqual([
        "subagent",
      ]);
    });
    expect(hook().activeTab?.kind).toBe("subagent");

    // Re-enabling lets the panel open again; removing the plugin closes it.
    view.rerender(<Harness plugins={[active]} />);
    act(() => {
      hook().openPluginPanel(
        "braid.workspace-notes",
        "notes",
        "Workspace Notes",
      );
    });
    expect(kinds()).toEqual(["subagent", "plugin_panel"]);
    view.rerender(<Harness plugins={[]} />);
    await waitFor(() => expect(kinds()).toEqual(["subagent"]));
    await waitFor(() => {
      expect(storedScopes()[scope]?.tabs.map((tab) => tab.kind)).toEqual([
        "subagent",
      ]);
    });
  });
});
