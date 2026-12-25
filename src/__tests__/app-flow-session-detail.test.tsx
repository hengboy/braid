import type {
  Approval,
  AttachmentInfo,
  SubagentItem,
  ToolCallProgress,
  Turn,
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
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type {
  AnyRecord,
  AppClient,
  FakeClient,
} from "./support/app-flow-harness";
import {
  approval,
  asRecord,
  createFakeClient,
  dispatched,
  hostDescriptor,
  hotSnapshot,
  openThread,
  persistedTurn,
  platformHarness,
  renderApp,
  seedThread,
  subagentCapabilities,
  subagentHistoryResult,
  subagentItem,
  subagentRun,
  subagentSummary,
  thread,
  turn,
} from "./support/app-flow-harness";

describe("session detail work log and tool evidence", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  type User = ReturnType<typeof userEvent.setup>;

  function evidenceTool(
    seed: Partial<ToolCallProgress> &
      Pick<ToolCallProgress, "tool_call_id" | "name" | "category">,
  ): ToolCallProgress {
    return {
      status: "completed",
      output_preview: null,
      blob_sha256: null,
      ...seed,
    };
  }

  const WORK_LOG_NAME =
    /work log|work summary|tool activity|tool calls|\btools?\b|activities|entries|\bsteps?\b|expand work/i;

  function turnRoot(turnId: string): HTMLElement {
    const root = document.querySelector(
      `[data-turn-id="${turnId}"]`,
    ) as HTMLElement | null;
    expect(root, `turn row ${turnId}`).not.toBeNull();
    return root as HTMLElement;
  }

  function workLogSummary(root: HTMLElement): HTMLElement | null {
    return (
      within(root).queryByRole("button", { name: WORK_LOG_NAME }) ??
      (root.querySelector("[data-work-log-summary]") as HTMLElement | null)
    );
  }

  async function openWorkLog(user: User, turnId: string): Promise<HTMLElement> {
    const root = turnRoot(turnId);
    const summary = workLogSummary(root);
    expect(summary, `collapsed work log summary for ${turnId}`).not.toBeNull();
    await user.click(summary as HTMLElement);
    return root;
  }

  /** The nearest button that toggles one entry, or a nearby expand control. */
  function expandControlFor(title: string): HTMLElement | null {
    const label = screen.queryByText(title);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    while (node && node !== document.body) {
      if (node.tagName === "BUTTON") return node;
      node = node.parentElement;
    }
    node = label as HTMLElement;
    while (node && node !== document.body) {
      const button = within(node).queryByRole("button", {
        name: /expand|details|show|view/i,
      });
      if (button) return button;
      node = node.parentElement;
    }
    return null;
  }

  async function expandEntry(user: User, title: string): Promise<void> {
    const control = expandControlFor(title);
    expect(control, `expand control for ${title}`).not.toBeNull();
    await user.click(control as HTMLElement);
  }

  function precedes(a: HTMLElement, b: HTMLElement): boolean {
    return (
      (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0
    );
  }

  function entryText(label: string): string {
    const element = screen.queryByText(label);
    if (!element) return "";
    const row = element.closest(
      "[data-tool-call-id], li",
    ) as HTMLElement | null;
    return ((row ?? element.parentElement)?.textContent ?? "").replace(
      /\s+/g,
      " ",
    );
  }

  function mentions(text: string, count: number, category: RegExp): boolean {
    const word: Record<number, string> = { 1: "one", 2: "two" };
    const number = `(?:\\b${count}\\b|\\b${word[count] ?? count}\\b)`;
    const countFirst = new RegExp(
      `${number}[^\\d]{0,40}(?:${category.source})`,
      "i",
    );
    const categoryFirst = new RegExp(
      `(?:${category.source})[^\\d]{0,40}${number}`,
      "i",
    );
    return countFirst.test(text) || categoryFirst.test(text);
  }

  function hasDuration(text: string): boolean {
    return (
      /\b\d+(?:\.\d+)?\s*(?:ms|s\b|sec\b|secs\b|seconds?\b|m\b|min\b|mins\b|minutes?\b|h\b|hours?\b)/i.test(
        text,
      ) || /\b\d+:\d{2}(?::\d{2})?\b/.test(text)
    );
  }

  function boundedCodeElement(text: string): HTMLElement | null {
    const label = screen.queryByText(text);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    let monospace = false;
    let bounded = false;
    while (node && node !== document.body) {
      const className = String(node.className ?? "");
      if (className.includes("font-mono")) monospace = true;
      if (
        /overflow-(auto|x-auto|hidden)|max-w-|max-h-|truncate|break-all/.test(
          className,
        )
      ) {
        bounded = true;
      }
      node = node.parentElement;
    }
    return monospace && bounded ? (label as HTMLElement) : null;
  }

  function copyButtonNear(text: string): HTMLElement | null {
    const label = screen.queryByText(text);
    if (!label) return null;
    let node: HTMLElement | null = label as HTMLElement;
    while (node && node !== document.body) {
      const button = within(node).queryByRole("button", { name: /^copy\b/i });
      if (button) return button;
      node = node.parentElement;
    }
    return null;
  }

  async function seedCompletedTurn(
    tools: ToolCallProgress[],
    overrides: Partial<Turn> = {},
  ): Promise<FakeClient> {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Session detail" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-detail",
            user_message: { text: "do the work", attachments: [] },
            assistant_message: "done",
            tool_calls: tools,
            ...overrides,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Session detail" }),
    ]);
    renderApp(client);
    await openThread("Session detail");
    return client;
  }

  it("AC-005 collapses the work log and expands entries chronologically and independently", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "read-1",
        name: "read_file",
        category: "file_read",
        title: "Read auth module",
        input: "src/auth.ts",
        started_at: 1000,
        finished_at: 1100,
      }),
      evidenceTool({
        tool_call_id: "read-2",
        name: "read_file",
        category: "file_read",
        title: "Read config module",
        input: "src/config.ts",
        started_at: 2000,
        finished_at: 2100,
      }),
      evidenceTool({
        tool_call_id: "edit-1",
        name: "apply_patch",
        category: "file_change",
        title: "Edit auth module",
        started_at: 3000,
        finished_at: 3200,
      }),
      evidenceTool({
        tool_call_id: "cmd-1",
        name: "shell",
        category: "command",
        title: "Run test suite",
        input: "cargo test",
        started_at: 4000,
        finished_at: 9000,
      }),
      evidenceTool({
        tool_call_id: "web-1",
        name: "web_search",
        category: "web_search",
        title: "Search the web",
        input: "rust ownership",
        started_at: 10000,
        finished_at: 10500,
        metadata: {
          files: [],
          todos: [],
          web: {
            query: "rust ownership",
            results: [
              {
                title: "Ownership chapter",
                url: "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
                snippet: "ownership-snippet-only",
              },
            ],
          },
        },
      }),
    ]);

    const root = turnRoot("turn-detail");
    // Consecutive non-edit tools and file_change edits partition into distinct
    // inline work/edit groups aligned on the timeline axis.
    const summaries = within(root).getAllByRole("button", {
      name: WORK_LOG_NAME,
    });
    expect(summaries, "reads, edit, and command/web groups").toHaveLength(3);
    const combinedLabels = summaries
      .map((button) => button.getAttribute("aria-label") ?? "")
      .join(" ");
    expect(mentions(combinedLabels, 2, /read/i), "two reads").toBe(true);
    expect(mentions(combinedLabels, 1, /(change|edit)/i), "one edit").toBe(
      true,
    );
    expect(mentions(combinedLabels, 1, /(command|shell)/i), "one command").toBe(
      true,
    );
    expect(mentions(combinedLabels, 1, /web/i), "one web search").toBe(true);

    const titles = [
      "Read auth module",
      "Read config module",
      "Edit auth module",
      "Run test suite",
      "Search the web",
    ];
    for (const hidden of titles) {
      expect(
        screen.queryByText(hidden),
        `${hidden} hidden while collapsed`,
      ).not.toBeInTheDocument();
    }

    for (const button of summaries) {
      await user.click(button);
    }

    const nodes = titles.map((title) => {
      const node = screen.queryByText(title);
      expect(node, `${title} entry after expanding work groups`).not.toBeNull();
      return node as HTMLElement;
    });
    for (let index = 1; index < nodes.length; index += 1) {
      expect(
        precedes(nodes[index - 1]!, nodes[index]!),
        `${titles[index - 1]} precedes ${titles[index]} by started_at`,
      ).toBe(true);
    }

    await expandEntry(user, "Run test suite");
    expect(await screen.findByText("cargo test")).toBeInTheDocument();
    expect(
      screen.queryByText("ownership-snippet-only"),
      "another entry stays collapsed",
    ).not.toBeInTheDocument();
    await expandEntry(user, "Search the web");
    expect(
      await screen.findByText("ownership-snippet-only"),
    ).toBeInTheDocument();
    expect(screen.getByText("cargo test")).toBeInTheDocument();
  });

  it("names the skill on a collapsed skill entry without repeating a title that carries it", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "skill-titled",
        name: "Skill",
        category: "skill",
        title: "Run review skill",
        metadata: {
          files: [],
          todos: [],
          skill: { name: "review-skill", arguments: '{"scope":"auth"}' },
        },
      }),
      evidenceTool({
        tool_call_id: "skill-named-title",
        name: "Skill",
        category: "skill",
        title: "Skill planning",
        metadata: {
          files: [],
          todos: [],
          skill: { name: "planning", arguments: null },
        },
      }),
    ]);
    await openWorkLog(user, "turn-detail");

    const titledRow = document.querySelector(
      '[data-tool-call-id="skill-titled"]',
    ) as HTMLElement | null;
    expect(titledRow, "skill entry row").not.toBeNull();
    expect(titledRow?.textContent).toContain("Run review skill");
    expect(
      titledRow?.textContent,
      "the collapsed row shows the skill name beside its title",
    ).toContain("review-skill");

    const namedTitleRow = document.querySelector(
      '[data-tool-call-id="skill-named-title"]',
    ) as HTMLElement | null;
    expect(namedTitleRow?.textContent).toContain("Skill planning");
    expect(
      namedTitleRow?.textContent,
      "a title that already carries the skill name stays unchanged",
    ).not.toContain("· planning");
  });

  it("AC-006 shows command text, output, exit 1 in bounded monospace with a copy action", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async (_text: string): Promise<void> => {});
    const originalClipboard = Object.getOwnPropertyDescriptor(
      navigator,
      "clipboard",
    );
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      await seedCompletedTurn([
        evidenceTool({
          tool_call_id: "cmd-evidence",
          name: "shell",
          category: "command",
          title: "Run cargo test",
          input: "cargo test",
          input_truncated: false,
          status: "failed",
          output_preview: "1 test failed in main.rs",
          exit_code: 1,
          started_at: 1000,
          finished_at: 9000,
        }),
      ]);
      await openWorkLog(user, "turn-detail");
      await expandEntry(user, "Run cargo test");

      expect(await screen.findByText("cargo test")).toBeInTheDocument();
      expect(screen.getByText("1 test failed in main.rs")).toBeInTheDocument();
      expect(screen.getByText(/exit\s*1/i)).toBeInTheDocument();
      expect(
        boundedCodeElement("cargo test"),
        "command in bounded monospace area",
      ).not.toBeNull();
      expect(
        boundedCodeElement("1 test failed in main.rs"),
        "output in bounded monospace area",
      ).not.toBeNull();

      const copy =
        screen.queryByRole("button", { name: /^copy command$/i }) ??
        copyButtonNear("cargo test");
      expect(copy, "copy command action").not.toBeNull();
      // userEvent installs its own clipboard stub; restore the spy before the
      // copy click so the inspector writes through the observed mock.
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });
      await user.click(copy as HTMLElement);
      expect(writeText).toHaveBeenCalledWith("cargo test");
    } finally {
      if (originalClipboard) {
        Object.defineProperty(navigator, "clipboard", originalClipboard);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    }
  });

  it("AC-008 remaining categories expose their dedicated evidence", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "read-evidence",
        name: "read_file",
        category: "file_read",
        title: "Read auth source",
        input: "src/lib/auth.ts",
        output_preview: "export function signIn() { return true; }",
        metadata: { files: [{ path: "src/lib/auth.ts" }], todos: [] },
      }),
      evidenceTool({
        tool_call_id: "search-evidence",
        name: "grep",
        category: "file_search",
        title: "Find TODOs",
        input: "TODO",
        metadata: {
          files: [],
          todos: [],
          search: { pattern: "TODO", matches: ["src/a.ts:12", "src/b.ts:30"] },
        },
      }),
      evidenceTool({
        tool_call_id: "web-search-evidence",
        name: "web_search",
        category: "web_search",
        title: "Web query",
        input: "rust ownership",
        metadata: {
          files: [],
          todos: [],
          web: {
            query: "rust ownership",
            results: [
              {
                title: "Ownership chapter",
                url: "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
                snippet: "ownership-snippet-only",
              },
            ],
          },
        },
      }),
      evidenceTool({
        tool_call_id: "web-fetch-evidence",
        name: "web_fetch",
        category: "web_fetch",
        title: "Fetch docs",
        metadata: {
          files: [],
          todos: [],
          web: {
            url: "https://example.com/docs",
            results: [],
            content: "Fetched document body",
          },
        },
      }),
      evidenceTool({
        tool_call_id: "todo-evidence",
        name: "update_plan",
        category: "todo_list",
        title: "Plan steps",
        metadata: {
          files: [],
          todos: [
            { text: "Write tests", status: "completed" },
            { text: "Refactor parser", status: "in_progress" },
            { text: "Ship release", status: "pending" },
          ],
        },
      }),
      evidenceTool({
        tool_call_id: "dynamic-evidence",
        name: "mcp__custom_tool",
        category: "dynamic",
        title: "Dynamic tool",
        input: '{"query":"x","limit":5}',
      }),
      evidenceTool({
        tool_call_id: "skill-evidence",
        name: "Skill",
        category: "skill",
        title: "Run review skill",
        metadata: {
          files: [],
          todos: [],
          skill: { name: "review-skill", arguments: '{"scope":"auth"}' },
        },
      }),
    ]);
    await openWorkLog(user, "turn-detail");

    await expandEntry(user, "Read auth source");
    expect(await screen.findByText("src/lib/auth.ts")).toBeInTheDocument();
    expect(screen.getByText(/export function signIn\(\)/)).toBeInTheDocument();

    await expandEntry(user, "Find TODOs");
    expect(await screen.findByText("src/a.ts:12")).toBeInTheDocument();
    expect(screen.getByText("src/b.ts:30")).toBeInTheDocument();

    await expandEntry(user, "Web query");
    expect(await screen.findByText("rust ownership")).toBeInTheDocument();
    const resultLink = await screen.findByRole("link", {
      name: /Ownership chapter/i,
    });
    expect(resultLink).toHaveAttribute(
      "href",
      "https://doc.rust-lang.org/book/ch04-01-what-is-ownership.html",
    );
    expect(resultLink.getAttribute("rel") ?? "").toMatch(/noopener/);

    await expandEntry(user, "Fetch docs");
    expect(
      await screen.findByText("Fetched document body"),
    ).toBeInTheDocument();
    expect(
      screen
        .getAllByRole("link")
        .some(
          (link) => link.getAttribute("href") === "https://example.com/docs",
        ),
    ).toBe(true);

    await expandEntry(user, "Plan steps");
    // The session context card also lists the current plan, so read the steps
    // from this tool's own evidence instead of the whole document.
    const planRow = expandControlFor("Plan steps")?.closest(
      "[data-tool-call-id], li",
    ) as HTMLElement | null;
    expect(planRow).not.toBeNull();
    for (const text of ["Write tests", "Refactor parser", "Ship release"]) {
      expect(
        await within(planRow as HTMLElement).findByText(text),
      ).toBeInTheDocument();
    }
    const planText = entryText("Plan steps");
    expect(planText).toMatch(/completed|done/i);
    expect(planText).toMatch(/in.progress|active|running/i);
    expect(planText).toMatch(/pending/i);

    await expandEntry(user, "Dynamic tool");
    expect(await screen.findByText("mcp__custom_tool")).toBeInTheDocument();
    const dynamicText = entryText("Dynamic tool").replace(/\s+/g, " ");
    expect(dynamicText).toMatch(/"query"\s*:\s*"x"/);
    expect(dynamicText).toMatch(/"limit"\s*:\s*5/);

    await expandEntry(user, "Run review skill");
    const skillText = entryText("Run review skill").replace(/\s+/g, " ");
    expect(skillText).toMatch(/skill/i);
    expect(skillText).toContain("review-skill");
    expect(skillText).toMatch(/"scope"\s*:\s*"auth"/);
  });

  it("AC-008 a missing optional field renders a neutral label rather than a broken panel", async () => {
    const user = userEvent.setup();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "fetch-empty",
        name: "web_fetch",
        category: "web_fetch",
        title: "Fetch without content",
        metadata: {
          files: [],
          todos: [],
          web: { url: "https://example.com/empty", results: [] },
        },
      }),
    ]);
    await openWorkLog(user, "turn-detail");
    await expandEntry(user, "Fetch without content");
    expect(
      await screen.findByText("https://example.com/empty"),
    ).toBeInTheDocument();
    const panel = entryText("Fetch without content");
    expect(panel).toMatch(
      /not provided|no content|unavailable|not available|none|unknown|empty/i,
    );
    expect(panel).not.toMatch(/undefined|\[object Object\]|NaN/);
  });

  function fileLightbox(): HTMLElement | null {
    return (document.querySelector('[role="dialog"]') ??
      document.querySelector("[data-testid*=lightbox]") ??
      document.querySelector("[data-testid*=Lightbox]") ??
      document.querySelector("dialog")) as HTMLElement | null;
  }

  function seedFileReadTurn(
    client: FakeClient,
    turnId: string,
    title: string,
    path: string,
  ): void {
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "File preview" },
      {
        turns: [
          persistedTurn({
            turn_id: turnId,
            tool_calls: [
              evidenceTool({
                tool_call_id: `read-${turnId}`,
                name: "read_file",
                category: "file_read",
                title,
                input: path,
                metadata: { files: [{ path }], todos: [] },
              }),
            ],
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "File preview" }),
    ]);
  }

  it("AC-009 PNG file read renders a bounded thumbnail that opens and dismisses the lightbox", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.http.getWorkspaceFile.mockResolvedValue(
      new Blob(["png-bytes"], { type: "image/png" }),
    );
    const path = "docs/shot.png";
    seedFileReadTurn(client, "turn-image", "Read screenshot", path);
    renderApp(client);
    await openThread("File preview");
    await openWorkLog(user, "turn-image");
    await expandEntry(user, "Read screenshot");

    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith("ws-1", path),
    );
    const root = turnRoot("turn-image");
    const thumbnail = await within(root).findByRole("img", {
      name: /shot\.png/i,
    });
    expect(
      thumbnail.getAttribute("alt") ?? "",
      "thumbnail names the workspace file",
    ).toContain("shot.png");
    expect(
      String(thumbnail.className),
      "thumbnail carries a sizing class",
    ).toMatch(/max-|w-|h-|size-|object-/i);

    fireEvent.click(thumbnail);
    const lightbox = fileLightbox();
    expect(lightbox, "thumbnail opens the accessible lightbox").not.toBeNull();
    expect(
      within(lightbox as HTMLElement).getByRole("img"),
      "lightbox shows the fetched image",
    ).toBeInTheDocument();
    await user.click(
      within(lightbox as HTMLElement).getByRole("button", { name: /close/i }),
    );
    expect(fileLightbox(), "close action dismisses the lightbox").toBeNull();

    fireEvent.click(thumbnail);
    expect(fileLightbox()).not.toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(fileLightbox(), "Escape dismisses the lightbox").toBeNull(),
    );
  });

  it("AC-009 UTF-8 text file is fetched on demand and rendered as selectable monospace", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const body = "export const answer = 42;\n// selectable text\n";
    client.http.getWorkspaceFile.mockResolvedValue(
      new Blob([body], { type: "text/plain; charset=utf-8" }),
    );
    const path = "src/answer.ts";
    seedFileReadTurn(client, "turn-text", "Read answer source", path);
    renderApp(client);
    await openThread("File preview");
    await openWorkLog(user, "turn-text");
    await expandEntry(user, "Read answer source");

    // On-demand fetch is satisfied either by an explicit load/preview action or
    // by an automatic fetch when the expanded entry mounts its file view.
    const root = turnRoot("turn-text");
    const load = within(root).queryByRole("button", {
      name: /load|preview|show file|fetch|open file/i,
    });
    if (load) await user.click(load);
    await waitFor(() =>
      expect(client.http.getWorkspaceFile).toHaveBeenCalledWith("ws-1", path),
    );

    const content = await within(root).findByText(/answer = 42/);
    expect(
      content,
      "fetched UTF-8 bytes are rendered as text",
    ).toBeInTheDocument();
    let node: HTMLElement | null = content as HTMLElement;
    let monospace = false;
    let bounded = false;
    while (node && node !== document.body) {
      const className = String(node.className ?? "");
      if (className.includes("font-mono") || node.tagName === "PRE")
        monospace = true;
      if (
        /overflow-(auto|x-auto|hidden)|max-w-|max-h-|truncate|break-all/.test(
          className,
        )
      ) {
        bounded = true;
      }
      node = node.parentElement;
    }
    expect(monospace, "text is selectable monospace content").toBe(true);
    expect(bounded, "text stays bounded so it cannot widen the pane").toBe(
      true,
    );
  });

  async function fallbackPanel(
    user: User,
    title: string,
    path: string,
    fetchImpl: () => Promise<Blob>,
  ): Promise<{ text: string; row: HTMLElement }> {
    const client = createFakeClient();
    client.http.getWorkspaceFile.mockImplementation(fetchImpl);
    seedFileReadTurn(client, "turn-fallback", title, path);
    const view = renderApp(client);
    try {
      await openThread("File preview");
      await openWorkLog(user, "turn-fallback");
      await expandEntry(user, title);
      const label = screen.getByText(title);
      const row = (label.closest("[data-tool-call-id], li") ??
        label.parentElement) as HTMLElement;
      return { text: (row.textContent ?? "").replace(/\s+/g, " "), row };
    } finally {
      view.unmount();
    }
  }

  it("AC-009 missing and oversize files show explicit non-crashing fallbacks", async () => {
    const user = userEvent.setup();
    const cases = [
      {
        label: "missing",
        title: "Read gone file",
        path: "docs/gone.png",
        fetch: () =>
          Promise.reject(
            Object.assign(new Error("Workspace file not found"), {
              code: "not_found",
              status: 404,
            }),
          ),
        reason:
          /not found|missing|unavailable|could not be found|does not exist/i,
      },
      {
        label: "oversize",
        title: "Read big file",
        path: "assets/big.png",
        fetch: () =>
          Promise.reject(
            Object.assign(new Error("preview is limited to 2097152 bytes"), {
              code: "payload_too_large",
              status: 413,
            }),
          ),
        reason:
          /too large|oversize|size limit|limited to|2\s*MiB|2\s*MB|exceeds/i,
      },
    ];
    for (const testCase of cases) {
      const { text, row } = await fallbackPanel(
        user,
        testCase.title,
        testCase.path,
        testCase.fetch,
      );
      expect(text, `${testCase.label} fallback names the reason`).toMatch(
        testCase.reason,
      );
      expect(
        text,
        `${testCase.label} fallback never leaks raw values`,
      ).not.toMatch(/undefined|\[object Object\]|NaN/);
      expect(
        within(row).queryByRole("img", {
          name: new RegExp(testCase.path.split("/").pop() ?? "$^"),
        }),
        `${testCase.label} must not render a broken image`,
      ).toBeNull();
    }
  });

  it("AC-009 binary and active HTML/SVG files show explicit non-crashing fallbacks", async () => {
    const user = userEvent.setup();
    const binary = new Blob([new Uint8Array([0x00, 0xff, 0x80])], {
      type: "application/octet-stream",
    });
    const activeSvg = new Blob(['<svg onload="alert(1)"></svg>'], {
      type: "application/octet-stream",
    });
    const activeHtml = new Blob(["<script>alert(1)</script>"], {
      type: "application/octet-stream",
    });
    const cases = [
      {
        label: "binary",
        title: "Read data file",
        path: "assets/blob.bin",
        blob: binary,
        reason:
          /binary|not previewable|cannot (?:be )?preview|unsupported|unsafe/i,
      },
      {
        label: "active SVG",
        title: "Read vector file",
        path: "assets/icon.svg",
        blob: activeSvg,
        reason:
          /unsafe|active|script|not previewable|cannot (?:be )?preview|unsupported|blocked|disallowed/i,
      },
      {
        label: "active HTML",
        title: "Read markup file",
        path: "assets/index.html",
        blob: activeHtml,
        reason:
          /unsafe|active|script|not previewable|cannot (?:be )?preview|unsupported|blocked|disallowed/i,
      },
    ];
    for (const testCase of cases) {
      const { text, row } = await fallbackPanel(
        user,
        testCase.title,
        testCase.path,
        async () => testCase.blob,
      );
      expect(text, `${testCase.label} fallback names the reason`).toMatch(
        testCase.reason,
      );
      expect(
        text,
        `${testCase.label} fallback never leaks raw values`,
      ).not.toMatch(/undefined|\[object Object\]|NaN/);
      expect(
        text,
        `${testCase.label} never echoes active markup`,
      ).not.toContain("alert(1)");
      expect(
        within(row).queryByRole("img", {
          name: new RegExp(
            (testCase.path.split("/").pop() ?? "$^").replace(".", "\\."),
          ),
        }),
        `${testCase.label} must not render a broken image`,
      ).toBeNull();
    }
  });

  it("AC-030 bounds the mounted work-log window and keeps one primary scroller", async () => {
    const user = userEvent.setup();
    const titles = Array.from(
      { length: 40 },
      (_, index) => `Bounded entry ${String(index).padStart(2, "0")}`,
    );
    await seedCompletedTurn(
      titles.map((title, index) =>
        evidenceTool({
          tool_call_id: `bounded-${index}`,
          name: "shell",
          category: "command",
          title,
          input: `echo ${index}`,
          started_at: index * 1000,
          finished_at: index * 1000 + 10,
        }),
      ),
    );
    await openWorkLog(user, "turn-detail");
    const mounted = () => titles.filter((title) => screen.queryByText(title));
    const initial = mounted();
    expect(initial.length).toBeGreaterThan(0);
    expect(
      initial.length,
      "mounted entries stay within the fixed window",
    ).toBeLessThanOrEqual(30);
    const control = screen.queryByRole("button", {
      name: /show\s*(more|earlier)|more entries|earlier entries|older entries|show previous|show next/i,
    });
    expect(control, "explicit Show more/earlier control").not.toBeNull();
    await user.click(control as HTMLElement);
    const changed = mounted();
    expect(
      changed.some((title) => !initial.includes(title)),
      "Show control changes the mounted window",
    ).toBe(true);

    const marked = Array.from(
      document.querySelectorAll('[data-primary-scroll="true"]'),
    ) as HTMLElement[];
    const scrollers =
      marked.length > 0
        ? marked
        : (Array.from(
            document.querySelectorAll(
              '[data-testid="virtual-timeline-scroll"]',
            ),
          ) as HTMLElement[]);
    expect(scrollers, "exactly one primary scroll container").toHaveLength(1);
  });

  it("AC-030 a long path and command stay inside bounded monospace areas", async () => {
    const user = userEvent.setup();
    const longPath = `src/${"very-long-nested-directory/".repeat(12)}Module.ts`;
    const longCommand =
      `cargo test --workspace ${"--feature long-feature-name ".repeat(10)}`.trim();
    await seedCompletedTurn([
      evidenceTool({
        tool_call_id: "long-read",
        name: "read_file",
        category: "file_read",
        title: "Read long path",
        input: longPath,
        metadata: { files: [{ path: longPath }], todos: [] },
      }),
      evidenceTool({
        tool_call_id: "long-command",
        name: "shell",
        category: "command",
        title: "Run long command",
        input: longCommand,
        started_at: 2000,
        finished_at: 3000,
      }),
    ]);
    await openWorkLog(user, "turn-detail");
    await expandEntry(user, "Read long path");
    await expandEntry(user, "Run long command");
    expect(
      boundedCodeElement(longPath),
      "long path stays in a bounded monospace area",
    ).not.toBeNull();
    expect(
      boundedCodeElement(longCommand),
      "long command stays in a bounded monospace area",
    ).not.toBeNull();
  });

  it("merges turn-linked activities into the turn row and orders unassigned activity by created_at", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const first = persistedTurn({
      turn_id: "turn-first",
      created_at: 10,
      user_message: { text: "first prompt", attachments: [] },
      assistant_message: "first done",
    });
    const second = persistedTurn({
      turn_id: "turn-second",
      ordinal: 2,
      created_at: 30,
      user_message: { text: "second prompt", attachments: [] },
      assistant_message: "second done",
    });
    seedThread(client, { title: "Ordering" }, { turns: [first, second] });
    client.http.listThreads.mockResolvedValue([thread({ title: "Ordering" })]);
    renderApp(client);
    await openThread("Ordering");
    expect(await screen.findByText("first prompt")).toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-linked",
            thread_id: "thread-1",
            turn_id: "turn-first",
            kind: "system",
            summary: "Linked notice",
            payload: {},
            created_at: 20,
          },
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-loose",
            thread_id: "thread-1",
            turn_id: null,
            kind: "system",
            summary: "Unassigned notice",
            payload: {},
            created_at: 25,
          },
        },
      });
    });

    const linked = await screen.findByText("Linked notice");
    const loose = await screen.findByText("Unassigned notice");
    const firstRoot = turnRoot("turn-first");
    const secondRoot = turnRoot("turn-second");
    expect(
      firstRoot.contains(linked),
      "turn-linked activity renders inside its turn row",
    ).toBe(true);
    expect(secondRoot.contains(linked)).toBe(false);
    expect(
      precedes(firstRoot, loose),
      "unassigned activity follows the earlier turn",
    ).toBe(true);
    expect(
      precedes(loose, secondRoot),
      "unassigned activity precedes the later turn",
    ).toBe(true);
  });

  it("renders a RestartActive system notice at the bottom of the interrupted turn before the next turn", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const stopped = persistedTurn({
      turn_id: "turn-stopped",
      created_at: 10,
      finished_at: 20,
      status: "cancelled",
      user_message: { text: "interrupted prompt", attachments: [] },
      assistant_message: "partial work before restart",
    });
    const next = persistedTurn({
      turn_id: "turn-next",
      ordinal: 2,
      created_at: 30,
      user_message: { text: "next prompt", attachments: [] },
      assistant_message: "next done",
    });
    seedThread(client, { title: "Restart notice" }, { turns: [stopped, next] });
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Restart notice" }),
    ]);
    renderApp(client);
    await openThread("Restart notice");
    expect(await screen.findByText("interrupted prompt")).toBeInTheDocument();

    const summary =
      "Turn interrupted to run the next message; stopped 2 running subagents.";
    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-restart",
            thread_id: "thread-1",
            turn_id: "turn-stopped",
            kind: "system",
            summary,
            payload: {
              reason: "restart_active",
              stopped_subagents: 2,
              stopped_subagent_ids: ["ses_a", "ses_b"],
            },
            created_at: 21,
          },
        },
      });
    });

    const notice = await screen.findByText(summary);
    const stoppedRoot = turnRoot("turn-stopped");
    const nextRoot = turnRoot("turn-next");
    expect(stoppedRoot.contains(notice)).toBe(true);
    expect(nextRoot.contains(notice)).toBe(false);
    expect(
      precedes(
        within(stoppedRoot).getByText(/partial work before restart/),
        notice,
      ),
      "the notice sits at the bottom of the interrupted turn after its output",
    ).toBe(true);
    expect(
      precedes(stoppedRoot, nextRoot),
      "the notice precedes the replacement turn",
    ).toBe(true);
  });

  it("renders a stop notice for a cancelled turn without any assistant output", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const stopped = persistedTurn({
      turn_id: "turn-silent-stop",
      created_at: 10,
      finished_at: 20,
      status: "cancelled",
      user_message: { text: "stopped before output", attachments: [] },
      assistant_message: "",
    });
    seedThread(client, { title: "Silent cancel" }, { turns: [stopped] });
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Silent cancel" }),
    ]);
    renderApp(client);
    await openThread("Silent cancel");
    expect(
      await screen.findByText("stopped before output"),
    ).toBeInTheDocument();

    const summary = "Turn stopped by user.";
    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "activity",
          activity: {
            activity_id: "act-silent-stop",
            thread_id: "thread-1",
            turn_id: "turn-silent-stop",
            kind: "system",
            summary,
            payload: {
              reason: "turn_cancelled",
              stopped_subagents: 0,
              stopped_subagent_ids: [],
            },
            created_at: 21,
          },
        },
      });
    });

    const notice = await screen.findByText(summary);
    expect(turnRoot("turn-silent-stop").contains(notice)).toBe(true);
  });
});

describe("session detail live state and assistant output", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  function findLightbox(): HTMLElement | null {
    return (document.querySelector('[role="dialog"]') ??
      document.querySelector("[data-testid*=lightbox]") ??
      document.querySelector("[data-testid*=Lightbox]") ??
      document.querySelector("dialog")) as HTMLElement | null;
  }

  function hasGradient(root: HTMLElement): boolean {
    return [...root.querySelectorAll("*")].some(
      (element) =>
        /gradient/.test(String(element.className)) ||
        /gradient/.test(element.getAttribute("style") ?? ""),
    );
  }

  function hasCollapseStyle(root: HTMLElement): boolean {
    return [...root.querySelectorAll("*")].some((element) =>
      /line-clamp|max-h|overflow-hidden|truncate|collapsed/i.test(
        `${String(element.className)} ${element.getAttribute("style") ?? ""}`,
      ),
    );
  }

  function liveFixture(client: FakeClient, threadId = "thread-live"): void {
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const activeTool: ToolCallProgress = {
      tool_call_id: "live-tool",
      name: "shell",
      status: "running",
      output_preview: "running tests",
      blob_sha256: null,
    };
    seedThread(
      client,
      { thread_id: threadId, title: "Live status", status: "working" },
      {
        turns: [
          turn({
            thread_id: threadId,
            status: "running",
            started_at: Date.now(),
          }),
        ],
        queued: [
          turn({
            thread_id: threadId,
            turn_id: "q1",
            status: "queued",
            user_message: { text: "first queued", attachments: [] },
          }),
          turn({
            thread_id: threadId,
            turn_id: "q2",
            status: "queued",
            user_message: { text: "second queued", attachments: [] },
          }),
        ],
        approvals: [approval({ thread_id: threadId, turn_id: "turn-1" })],
        hot: hotSnapshot({ turn_id: "turn-1", active_tools: [activeTool] }),
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: threadId, title: "Live status", status: "working" }),
    ]);
  }

  it("AC-012 live work fold shows elapsed time and the active tool", async () => {
    const base = new Date(2026, 0, 1, 0, 0, 0).getTime();
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(base);
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    try {
      const client = createFakeClient();
      liveFixture(client);

      renderApp(client);
      await openThread("Live status");
      const fold = await waitFor(() => {
        const element = document.querySelector("[data-work-fold]");
        expect(element).not.toBeNull();
        return element as HTMLElement;
      });
      const summary = fold.querySelector(
        "[data-work-log-summary]",
      ) as HTMLElement;
      expect(summary.textContent).toMatch(/Working/);
      expect(summary.textContent).toMatch(/shell/);
      // The queue keeps its own bar instead of a duplicated status strip.
      expect(screen.getByLabelText("Queued turns")).toBeInTheDocument();

      act(() => {
        nowSpy.mockReturnValue(base + 5000);
        vi.advanceTimersByTime(5000);
      });
      expect(summary.textContent).toMatch(/Working for 5\.0s/);
    } finally {
      vi.useRealTimers();
      nowSpy.mockRestore();
    }
  });

  it("remembers the live work fold disclosure per conversation", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    liveFixture(client);
    seedThread(client, {
      thread_id: "thread-quiet",
      title: "Quiet thread",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-live",
        title: "Live status",
        status: "working",
      }),
      thread({
        thread_id: "thread-quiet",
        title: "Quiet thread",
        status: "idle",
      }),
    ]);

    renderApp(client);
    await openThread("Live status");
    const liveSummary = async (): Promise<HTMLElement> =>
      waitFor(() => {
        const element = document.querySelector("[data-work-log-summary]");
        expect(element).not.toBeNull();
        return element as HTMLElement;
      });

    // The live fold starts collapsed even while it carries tool calls.
    let summary = await liveSummary();
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector('[data-tool-call-id="live-tool"]'),
    ).toBeNull();

    await user.click(summary);
    expect(summary).toHaveAttribute("aria-expanded", "true");
    expect(
      document.querySelector('[data-tool-call-id="live-tool"]'),
    ).not.toBeNull();

    // Leaving for another conversation and returning restores the last choice.
    await openThread("Quiet thread");
    expect(document.querySelector("[data-work-log-summary]")).toBeNull();
    await openThread("Live status");
    summary = await liveSummary();
    expect(summary).toHaveAttribute("aria-expanded", "true");
    expect(
      document.querySelector('[data-tool-call-id="live-tool"]'),
    ).not.toBeNull();

    await user.click(summary);
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector('[data-tool-call-id="live-tool"]'),
    ).toBeNull();

    // A collapsed choice is remembered the same way.
    await openThread("Quiet thread");
    await openThread("Live status");
    summary = await liveSummary();
    expect(summary).toHaveAttribute("aria-expanded", "false");
    expect(
      document.querySelector('[data-tool-call-id="live-tool"]'),
    ).toBeNull();
  });

  it("AC-012 stop controls stay actionable and the status explains stopping", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    liveFixture(client);

    renderApp(client);
    await openThread("Live status");
    const stop = screen.getByRole("button", { name: "Stop" });
    expect(
      stop,
      "the composer should keep the merged send/stop action",
    ).toBeVisible();

    await user.click(stop as HTMLElement);
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(1),
    );
    expect(dispatched(client, "turn_cancel")[0]).toEqual(
      expect.objectContaining({ hold_queue: false }),
    );

    const holds = screen.getAllByRole("button", {
      name: /stop\s*&\s*hold queue/i,
    });
    expect(holds.length).toBeGreaterThan(0);
    await user.click(holds[0]!);
    await waitFor(() =>
      expect(dispatched(client, "turn_cancel")).toHaveLength(2),
    );
    expect(dispatched(client, "turn_cancel")[1]).toEqual(
      expect.objectContaining({ hold_queue: true }),
    );
    expect(
      screen.getByRole("button", { name: "Stopping" }),
    ).toBeInTheDocument();
  });

  it("AC-013 live thinking caps the preview, marks it live and replaces it with full Markdown", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const markers = [
      "decision start",
      "line two alpha",
      "line three bravo",
      "line four charlie",
      "line five delta",
      "line six echo",
    ];
    const reasoning = ["**decision start**", ...markers.slice(1)].join("\n");
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-think", title: "Live thinking", status: "working" },
      {
        turns: [
          turn({
            thread_id: "thread-think",
            turn_id: "turn-think",
            status: "running",
          }),
        ],
        hot: hotSnapshot({ turn_id: "turn-think", reasoning }),
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-think",
        title: "Live thinking",
        status: "working",
      }),
    ]);

    renderApp(client);
    await openThread("Live thinking");
    const pane = await screen.findByRole("region", {
      name: /thread workspace/i,
    });
    const countMarkers = () =>
      markers.filter((marker) => (pane.textContent ?? "").includes(marker))
        .length;

    expect(pane.textContent).toMatch(/live|streaming/i);
    expect(
      countMarkers(),
      "the live preview should show at most four lines",
    ).toBeLessThanOrEqual(4);

    const thinkingRow =
      within(pane).queryByRole("button", {
        name: /thinking|reasoning|live/i,
      }) ?? (pane.querySelector("summary") as HTMLElement | null);
    expect(
      thinkingRow,
      "the thinking preview should be activatable",
    ).not.toBeNull();
    await user.click(thinkingRow as HTMLElement);

    expect(countMarkers()).toBe(markers.length);
    expect(
      within(pane).getByText("decision start").closest("strong"),
    ).not.toBeNull();
    expect(
      ((pane.textContent ?? "").match(/line six echo/g) ?? []).length,
      "the preview must be replaced, not duplicated",
    ).toBe(1);
  });

  it("AC-013 persisted reasoning stays collapsed and expands through the Markdown renderer", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-done", title: "Done reasoning", status: "idle" },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-done",
            turn_id: "turn-done",
            reasoning_summary: "**Chosen** design after review.\nsecond line",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-done", title: "Done reasoning" }),
    ]);

    renderApp(client);
    await openThread("Done reasoning");
    const root = await waitFor(() => {
      const found = document.querySelector(
        '[data-turn-id="turn-done"]',
      ) as HTMLElement | null;
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });

    const collapsible: HTMLElement | null =
      root.querySelector("details") ??
      within(root).queryByRole("button", {
        name: /reasoning|thinking|worked/i,
      });
    expect(
      collapsible,
      "persisted reasoning should be collapsed",
    ).not.toBeNull();
    if (collapsible instanceof HTMLDetailsElement) {
      expect(collapsible).not.toHaveAttribute("open");
      await user.click(collapsible.querySelector("summary") as HTMLElement);
    } else {
      expect(collapsible).toHaveAttribute("aria-expanded", "false");
      await user.click(collapsible as HTMLElement);
      const innerDetails = root.querySelector("details");
      if (innerDetails && !innerDetails.open) {
        await user.click(innerDetails.querySelector("summary") as HTMLElement);
      }
    }

    expect(within(root).getByText("Chosen").closest("strong")).not.toBeNull();
    expect(within(root).getByText(/second line/)).toBeInTheDocument();
  });

  it("AC-017 attachment image opens a lightbox that closes on close and Escape", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    descriptor.capabilities.supports_attachments = true;
    descriptor.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, descriptor);
    const picture: AttachmentInfo = {
      attachment_id: "att-img",
      thread_id: "thread-img",
      name: "shot.png",
      mime_type: "image/png",
      size_bytes: 128,
      sha256: "d".repeat(64),
      created_at: 1,
    };
    client.http.getAttachment.mockResolvedValue(
      new Blob(["png-bytes"], { type: "image/png" }),
    );
    seedThread(
      client,
      { thread_id: "thread-img", title: "Image attachment", status: "idle" },
      {
        turns: [
          turn({
            thread_id: "thread-img",
            turn_id: "turn-img",
            status: "completed",
            user_message: { text: "look at this", attachments: ["att-img"] },
          }),
        ],
        attachments: [picture],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-img", title: "Image attachment" }),
    ]);

    renderApp(client);
    await openThread("Image attachment");
    await user.click(
      await screen.findByRole("button", { name: "Open image shot.png" }),
    );

    const lightbox = await waitFor(() => {
      const found = findLightbox();
      expect(
        found,
        "the attachment image should open a lightbox",
      ).not.toBeNull();
      return found as HTMLElement;
    });
    expect(
      within(lightbox).getByRole("img"),
      "the lightbox should show the attachment image",
    ).toBeInTheDocument();
    await user.click(within(lightbox).getByRole("button", { name: /close/i }));
    expect(findLightbox()).toBeNull();

    await user.click(
      screen.getByRole("button", { name: "Open image shot.png" }),
    );
    expect(findLightbox()).not.toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(findLightbox()).toBeNull());
  });

  it("AC-017 long user message starts collapsed with a gradient and keeps attachments", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    descriptor.capabilities.supports_attachments = true;
    descriptor.capabilities.max_attachment_bytes = 1_000_000;
    client.store.setHostDescriptor(client.hostId, descriptor);
    const tail = "TAILMARKER-complete-message-ends-here";
    const note: AttachmentInfo = {
      attachment_id: "att-note",
      thread_id: "thread-long",
      name: "note.txt",
      mime_type: "text/plain",
      size_bytes: 32,
      sha256: "e".repeat(64),
      created_at: 1,
    };
    seedThread(
      client,
      { thread_id: "thread-long", title: "Long message", status: "idle" },
      {
        turns: [
          turn({
            thread_id: "thread-long",
            turn_id: "turn-long",
            status: "completed",
            user_message: {
              text: `${"BEGIN-LONG ".repeat(200)}${tail}`,
              attachments: ["att-note"],
            },
          }),
        ],
        attachments: [note],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-long", title: "Long message" }),
    ]);

    renderApp(client);
    await openThread("Long message");
    const root = await waitFor(() => {
      const found = document.querySelector(
        '[data-turn-id="turn-long"]',
      ) as HTMLElement | null;
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });

    const reveal = within(root).queryByRole("button", {
      name: /show full message/i,
    });
    expect(
      reveal,
      "a collapsed long message needs a Show full message control",
    ).not.toBeNull();
    expect(
      !(root.textContent ?? "").includes(tail) || hasCollapseStyle(root),
      "the long message should start collapsed",
    ).toBe(true);
    expect(
      hasGradient(root),
      "the collapsed message should show a gradient fade",
    ).toBe(true);
    expect(
      within(root).getByRole("button", { name: "Open note.txt" }),
    ).toBeInTheDocument();

    await user.click(reveal as HTMLElement);
    expect((root.textContent ?? "").includes(tail)).toBe(true);
    expect(
      within(root).getByRole("button", { name: "Open note.txt" }),
    ).toBeInTheDocument();
  });
});

describe("subagent rows and child view", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    platformHarness.mode = "web";
  });

  type DesktopManager = {
    hosts: () => AnyRecord[];
    totalPendingApprovals: () => number;
    onUpdate: (listener: () => void) => () => void;
    activeHostId: () => string;
    selectHost: (hostId: string) => void;
    pendingApprovals: () => Array<{
      hostId: string;
      hostName?: string;
      approval: Approval;
    }>;
    pendingActionApprovals: () => unknown[];
    authRequiredThreads: () => unknown[];
    respondApproval: (
      hostId: string,
      threadId: string,
      approvalId: string,
      decision: unknown,
    ) => Promise<unknown>;
    notify: () => void;
  };

  function createDesktopManager(client: FakeClient): DesktopManager {
    const listeners = new Set<() => void>();
    const pendingApprovals = () =>
      Object.values(
        client.store.getState().hosts[client.hostId]?.approvalsByThread ?? {},
      )
        .flat()
        .filter((item) => item.status === "pending")
        .map((item) => ({
          hostId: client.hostId,
          hostName: "Local Host",
          approval: item,
        }));
    return {
      hosts: () => [
        {
          hostId: client.hostId,
          displayName: "Local Host",
          kind: "local_embedded",
          status: "connected",
          pendingApprovals: pendingApprovals().length,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => pendingApprovals().length,
      onUpdate: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
      activeHostId: () => client.hostId,
      selectHost: () => undefined,
      pendingApprovals,
      pendingActionApprovals: () => [],
      authRequiredThreads: () => [],
      respondApproval: (_hostId, threadId, approvalId, decision) =>
        client.submit({
          method: "approval_respond",
          thread_id: threadId,
          approval_id: approvalId,
          decision,
          command_id: "cmd-approval",
        }),
      notify: () => {
        for (const listener of listeners) listener();
      },
    };
  }

  function renderDesktop(client: FakeClient, manager: DesktopManager) {
    return render(
      <AppProviders>
        <App
          client={client as unknown as AppClient}
          manager={
            manager as unknown as NonNullable<
              Parameters<typeof App>[0]["manager"]
            >
          }
        />
      </AppProviders>,
    );
  }

  /**
   * Opens one child run from the session context card: a running run sits in
   * the inline list, while a finished run needs its History disclosure opened.
   */
  async function openChildView(
    user: ReturnType<typeof userEvent.setup>,
    subagentId: string,
  ): Promise<HTMLElement> {
    const running = document.querySelector(
      `[data-session-context-running-run="${subagentId}"]`,
    );
    if (running instanceof HTMLElement) {
      await user.click(running);
    } else {
      const toggle = document.querySelector(
        "[data-session-context-history-toggle]",
      );
      if (!(toggle instanceof HTMLElement)) {
        throw new Error("subagent history toggle is missing");
      }
      await user.click(toggle);
      const run = await waitFor(() => {
        const element = document.querySelector(
          `[data-session-context-history-run="${subagentId}"]`,
        );
        expect(element, `history run ${subagentId}`).not.toBeNull();
        return element as HTMLElement;
      });
      await user.click(run);
    }
    return waitFor(() => {
      const view = document.querySelector(
        `[data-subagent-view="${subagentId}"]`,
      );
      expect(view, `child view ${subagentId}`).not.toBeNull();
      return view as HTMLElement;
    });
  }

  it("AC-024 keeps subagents out of the timeline and lists them in the session context panel", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const progressTail = "and never repeating the trailing fragment";
    const longProgress = `Reading every auth call site ${progressTail} ${"detail ".repeat(40)}`;
    seedThread(
      client,
      { title: "Subagent turns" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "Parent one done",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Parent two done",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            parent_turn_id: "turn-1",
            status: "running",
            progress: longProgress,
          }),
          subagentSummary({
            subagent_id: "sa-2",
            parent_turn_id: "turn-2",
            provider: "codex",
            status: "running",
          }),
          subagentSummary({
            subagent_id: "sa-3",
            parent_turn_id: "turn-2",
            provider: "claude",
            status: "completed",
            finished_at: 61_000,
          }),
          subagentSummary({
            subagent_id: "sa-4",
            parent_turn_id: "turn-2",
            provider: "opencode",
            status: "running",
          }),
          subagentSummary({
            subagent_id: "sa-5",
            parent_turn_id: "turn-2",
            provider: "acp-custom",
            status: "failed",
            error_code: "child_failed",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Subagent turns" }),
    ]);
    renderApp(client);
    await openThread("Subagent turns");
    expect(await screen.findByText("Parent one done")).toBeInTheDocument();

    // The timeline renders no subagent rows, groups or completion notices.
    const timeline = document.querySelector(
      '[data-testid="virtual-timeline-scroll"]',
    );
    expect(timeline).not.toBeNull();
    expect(timeline?.querySelector("[data-subagent-id]")).toBeNull();
    expect(timeline?.querySelector("[data-subagent-group]")).toBeNull();
    expect(timeline?.querySelector("[data-subagent-completion]")).toBeNull();
    expect(timeline?.textContent ?? "").not.toMatch(/Show \d+ subagents/);

    // Running runs stay listed in the right-hand session context card.
    const single = await waitFor(() => {
      const element = document.querySelector(
        '[data-session-context-running-run="sa-1"]',
      );
      expect(element, "running subagent card").not.toBeNull();
      return element as HTMLElement;
    });
    expect(single).toHaveTextContent("Auth audit");
    expect(single.querySelector("[data-subagent-status]")).not.toBeNull();
    expect(single).toHaveTextContent("Reading every auth call site");

    // The other running runs share the card, while finished runs fold into History.
    expect(
      document.querySelector('[data-session-context-running-run="sa-2"]'),
    ).not.toBeNull();
    expect(
      document.querySelector('[data-session-context-running-run="sa-4"]'),
    ).not.toBeNull();
    expect(
      document.querySelector("[data-session-context-history-toggle]"),
    ).toHaveTextContent("History (2)");

    await user.click(single);
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-view="sa-1"]'),
      ).not.toBeNull(),
    );
    const tab = document.querySelector(
      '[data-workbench-tab-id="subagent:thread-1:sa-1"]',
    );
    expect(tab).not.toBeNull();
    expect(tab).toHaveAttribute("data-workbench-tab-kind", "subagent");
  });

  it("AC-024 opens a child view in a right-pane tab beside the parent timeline", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Child views" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "Parent one",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Parent two",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-steer",
            parent_turn_id: "turn-1",
            title: "Steerable child",
            status: "running",
            capabilities: subagentCapabilities({
              steer: true,
              cancel: true,
              child_approval: false,
            }),
          }),
          subagentSummary({
            subagent_id: "sa-readonly",
            parent_turn_id: "turn-2",
            title: "Read only child",
            status: "completed",
            finished_at: 61_000,
            capabilities: subagentCapabilities({ native_child_events: false }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-steer"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-steer",
        title: "Steerable child",
        capabilities: subagentCapabilities({ steer: true, cancel: true }),
      }),
      [
        subagentItem(1, { kind: "reasoning", text: "Child reasoning summary" }),
        subagentItem(2, { kind: "tool", text: "Ran cargo test" }),
      ],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Child views" }),
    ]);
    renderApp(client);
    await openThread("Child views");
    expect(await screen.findByText("Parent one")).toBeInTheDocument();

    const view = await openChildView(user, "sa-steer");
    // Parent timeline stays mounted beside the dynamic subagent tab.
    expect(screen.getByText("Parent one")).toBeInTheDocument();
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(panel).getByRole("tab", { name: /Steerable child/i }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(view).getByText("Child reasoning summary"),
    ).toBeInTheDocument();
    expect(within(view).getByText("Ran")).toBeInTheDocument();
    expect(within(view).getByText(/cargo test/)).toBeInTheDocument();
    const steer =
      within(view).queryByRole("textbox", { name: /steer/i }) ??
      within(view).queryByPlaceholderText(/steer/i);
    expect(steer, "steer composer").not.toBeNull();
    expect(
      within(view).getByRole("button", { name: /cancel/i }),
    ).toBeInTheDocument();
    expect(within(view).queryByRole("button", { name: /approve/i })).toBeNull();
    expect(
      within(view).getByText(
        /no child approval|approvals? (are )?(not )?(available|supported)|child approval.*(disabled|unavailable)/i,
      ),
    ).toBeInTheDocument();

    await user.click(
      within(panel).getByRole("button", { name: "Close Steerable child" }),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-subagent-view]")).toBeNull(),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.getByText("Parent one")).toBeInTheDocument();

    const readonly = await openChildView(user, "sa-readonly");
    expect(within(readonly).getByText(/read-only/i)).toBeInTheDocument();
    expect(within(readonly).queryByRole("textbox")).toBeNull();
    expect(
      within(readonly).queryByRole("button", { name: /cancel/i }),
    ).toBeNull();
    expect(
      within(readonly).queryByRole("button", { name: /approve/i }),
    ).toBeNull();
  });

  it("AC-024 a child with an already-applied delta still loads full ordered history once and expands a truncated item", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Hydrated child" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-hydrate",
            title: "Hydrated child",
            status: "running",
            item_count: 3,
            last_sequence: 3,
          }),
        ],
      },
    );
    const ordered = [
      subagentItem(1, { text: "Child item 001" }),
      subagentItem(2, { text: "Already streamed item two" }),
      subagentItem(3, {
        text: "Truncated child preview",
        text_truncated: true,
        blob_sha256: "blob-hydrate-3",
      }),
    ];
    // The parent stream already applied one delta before the pane was opened.
    client.store.applyEvent(client.hostId, {
      seq: 20,
      stream_id: "thread:thread-1",
      event: {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-hydrate",
        item: ordered[1] as SubagentItem,
      },
    });
    client.subagentHistories["sa-hydrate"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-hydrate",
        title: "Hydrated child",
        status: "running",
        item_count: ordered.length,
        last_sequence: ordered.length,
      }),
      ordered,
    );
    client.http.getBlob.mockResolvedValue(
      new Blob(["complete truncated child text marker"]),
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Hydrated child" }),
    ]);

    renderApp(client);
    await openThread("Hydrated child");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const view = await openChildView(user, "sa-hydrate");

    await waitFor(() =>
      expect(client.subagentHistory).toHaveBeenCalledWith(
        "thread-1",
        "sa-hydrate",
      ),
    );
    await waitFor(() =>
      expect(within(view).getByText(/Child item 001/)).toBeInTheDocument(),
    );
    expect(
      within(view).getByText("Truncated child preview"),
    ).toBeInTheDocument();
    expect(
      (view.textContent ?? "").match(/Already streamed item two/g) ?? [],
      "a replayed delta is merged by sequence instead of duplicated",
    ).toHaveLength(1);
    const mounted = Array.from(
      view.querySelectorAll("[data-subagent-item]"),
    ).map((item) => item.textContent ?? "");
    expect(mounted.join("\n")).toMatch(
      /Child item 001[\s\S]*Already streamed item two[\s\S]*Truncated child preview/,
    );

    const expand = within(view)
      .getAllByRole("button")
      .find((button) =>
        /show full|expand|full text|view full/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    expect(
      expand,
      "a truncated item expands through the blob reader",
    ).toBeDefined();
    await user.click(expand as HTMLElement);
    await waitFor(() =>
      expect(client.http.getBlob).toHaveBeenCalledWith("blob-hydrate-3"),
    );
    expect(
      await within(view).findByText(/complete truncated child text marker/i),
    ).toBeInTheDocument();
  });

  it("AC-023 unsupported steer and cancel leave the read-only run unchanged", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Read only run" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-readonly",
            title: "Read only child",
            status: "completed",
            finished_at: 61_000,
            capabilities: subagentCapabilities({ native_child_events: false }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-readonly"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-readonly",
        title: "Read only child",
        status: "completed",
        finished_at: 61_000,
        capabilities: subagentCapabilities({ native_child_events: false }),
        item_count: 1,
        last_sequence: 1,
      }),
      [subagentItem(1, { text: "Final child result" })],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Read only run" }),
    ]);

    renderApp(client);
    await openThread("Read only run");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const before = JSON.stringify(
      client.store.getState().hosts[client.hostId]?.subagentRunsByThread?.[
        "thread-1"
      ],
    );

    const view = await openChildView(user, "sa-readonly");
    expect(within(view).getByText(/read-only/i)).toBeInTheDocument();
    expect(within(view).getByText("Final child result")).toBeInTheDocument();
    expect(within(view).queryByRole("textbox")).toBeNull();
    expect(
      within(view).queryByRole("button", { name: /cancel|steer|approve/i }),
    ).toBeNull();

    const host = client.store.getState().hosts[client.hostId];
    expect(
      host?.subagentRunsByThread?.["thread-1"]?.find(
        (run) => run.subagent_id === "sa-readonly",
      )?.status,
    ).toBe("completed");
    expect(JSON.stringify(host?.subagentRunsByThread?.["thread-1"])).toBe(
      before,
    );
    const controlMethods = client.submit.mock.calls
      .map(([command]) => String(asRecord(command)?.method ?? ""))
      .filter(
        (method) =>
          method.startsWith("subagent_steer") ||
          method.startsWith("subagent_cancel"),
      );
    expect(controlMethods).toHaveLength(0);
  });

  it("AC-023 a capable child dispatches steer with trimmed text and cancel without fabricating unsupported controls", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Steerable child" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-steer",
            title: "Steerable child",
            status: "running",
            capabilities: subagentCapabilities({ steer: true, cancel: true }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-steer"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-steer",
        title: "Steerable child",
        capabilities: subagentCapabilities({ steer: true, cancel: true }),
      }),
      [subagentItem(1, { text: "Child is running the tests" })],
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Steerable child" }),
    ]);
    renderApp(client);
    const row = document.querySelector('[data-thread-id="thread-1"]');
    if (!(row instanceof HTMLElement)) {
      throw new Error("thread row missing");
    }
    await user.click(
      within(row).getByRole("button", { name: "Steerable child" }),
    );
    expect(await screen.findByText("Parent")).toBeInTheDocument();

    const view = await openChildView(user, "sa-steer");
    const steerBox =
      within(view).queryByRole("textbox", { name: /steer/i }) ??
      within(view).queryByPlaceholderText(/steer/i);
    expect(steerBox, "steer composer").not.toBeNull();
    await user.type(
      steerBox as HTMLElement,
      "   focus on the parser boundary  ",
    );

    const send = within(view)
      .getAllByRole("button")
      .find((button) =>
        /send|steer/i.test(
          `${button.getAttribute("aria-label") ?? ""} ${button.textContent ?? ""}`,
        ),
      );
    if (send) {
      await user.click(send);
    } else {
      await user.keyboard("{Enter}");
    }

    await waitFor(() => {
      const steer = client.submit.mock.calls
        .map(([command]) => asRecord(command))
        .find((command) => command?.method === "subagent_steer");
      expect(steer, "subagent_steer dispatch").toMatchObject({
        thread_id: "thread-1",
        subagent_id: "sa-steer",
        text: "focus on the parser boundary",
      });
    });

    await user.click(within(view).getByRole("button", { name: /cancel/i }));
    await waitFor(() => {
      const cancel = client.submit.mock.calls
        .map(([command]) => asRecord(command))
        .find((command) => command?.method === "subagent_cancel");
      expect(cancel, "subagent_cancel dispatch").toMatchObject({
        thread_id: "thread-1",
        subagent_id: "sa-steer",
      });
    });
  });

  it("AC-024 completed subagents fold into the session panel history without a timeline notice", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Completions" },
      {
        turns: [
          persistedTurn({
            turn_id: "turn-1",
            ordinal: 1,
            assistant_message: "One",
          }),
          persistedTurn({
            turn_id: "turn-2",
            ordinal: 2,
            assistant_message: "Two",
          }),
          persistedTurn({
            turn_id: "turn-3",
            ordinal: 3,
            assistant_message: "Three",
          }),
        ],
        subagents: [
          subagentSummary({ subagent_id: "sa-done", parent_turn_id: "turn-1" }),
          subagentSummary({
            subagent_id: "sa-failed",
            parent_turn_id: "turn-2",
          }),
          subagentSummary({
            subagent_id: "sa-stopped",
            parent_turn_id: "turn-3",
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Completions" }),
    ]);
    renderApp(client);
    await openThread("Completions");
    expect(await screen.findByText("One")).toBeInTheDocument();

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-done",
            status: "completed",
            finished_at: 2_000,
            result_preview: "done",
            item_count: 1,
            last_sequence: 1,
          }),
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-failed",
            status: "failed",
            finished_at: 2_000,
            error_code: "provider_failed",
          }),
        },
      });
      client.emit({
        seq: 22,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-stopped",
            status: "cancelled",
            finished_at: 2_000,
          }),
        },
      });
    });

    // No completion notice reaches the timeline.
    const timeline = document.querySelector(
      '[data-testid="virtual-timeline-scroll"]',
    );
    expect(timeline?.querySelector("[data-subagent-completion]")).toBeNull();
    expect(
      document.querySelectorAll("[data-subagent-completion]"),
    ).toHaveLength(0);

    // Every finished run folds into the panel's History disclosure.
    const toggle = await waitFor(() => {
      const element = document.querySelector(
        "[data-session-context-history-toggle]",
      );
      expect(element, "history toggle").not.toBeNull();
      return element as HTMLElement;
    });
    expect(toggle).toHaveTextContent("History (3)");
    await user.click(toggle);
    const historyRows = await waitFor(() => {
      const rows = document.querySelectorAll(
        "[data-session-context-history-run]",
      );
      expect(rows).toHaveLength(3);
      return Array.from(rows) as HTMLElement[];
    });
    const statuses = new Set(
      historyRows.map(
        (row) =>
          row
            .querySelector("[data-subagent-status]")
            ?.getAttribute("aria-label") ?? "",
      ),
    );
    expect(statuses).toContain("Completed");
    expect(statuses).toContain("Failed");
    expect(statuses).toContain("Stopped");
    expect(
      document.querySelector('[data-session-context-history-run="sa-done"]'),
    ).not.toBeNull();

    await user.click(
      document.querySelector(
        '[data-session-context-history-run="sa-done"]',
      ) as HTMLElement,
    );
    await waitFor(() =>
      expect(
        document.querySelector('[data-subagent-view="sa-done"]'),
      ).not.toBeNull(),
    );
    expect(
      document.querySelector(
        '[data-workbench-tab-id="subagent:thread-1:sa-done"]',
      ),
    ).not.toBeNull();
  });

  it("AC-033 a child approval stays out of the parent path and resolves inside its subagent tab", async () => {
    platformHarness.mode = "desktop";
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Child approval" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        approvals: [
          approval({
            approval_id: "child-approval-1",
            subagent_id: "sa-1",
            status: "pending",
          }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            status: "running",
            capabilities: subagentCapabilities({ child_approval: true }),
          }),
        ],
      },
    );
    client.subagentHistories["sa-1"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-1",
        capabilities: subagentCapabilities({ child_approval: true }),
      }),
      [subagentItem(1, { text: "Child asks to run the migration" })],
    );
    const manager = createDesktopManager(client);
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Child approval" }),
    ]);
    renderDesktop(client, manager);
    await openThread("Child approval");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Approve child-approval-1/i }),
      "a child approval stays out of the parent inline path",
    ).toBeNull();

    const view = await openChildView(user, "sa-1");
    expect(
      within(view).getByText("Child asks to run the migration"),
    ).toBeInTheDocument();
    const approve = within(view).getAllByRole("button", {
      name: /Approve child-approval-1/i,
    });
    expect(approve).toHaveLength(1);
    await user.click(approve[0] as HTMLElement);

    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toMatchObject({
      thread_id: "thread-1",
      approval_id: "child-approval-1",
      decision: { outcome: "approved" },
    });
    await waitFor(() =>
      expect(
        within(view).queryAllByRole("button", {
          name: /Approve child-approval-1/i,
        }),
      ).toHaveLength(0),
    );
    expect(view.textContent ?? "").toMatch(/approved/i);
  });

  it("AC-033 a late child approval is no longer actionable without changing the run", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Late child approval" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [
          subagentSummary({
            subagent_id: "sa-1",
            status: "running",
            capabilities: subagentCapabilities({ child_approval: true }),
          }),
        ],
      },
    );
    const items = [
      subagentItem(1, { text: "Child started the migration" }),
      subagentItem(2, { text: "Child stopped before the commit" }),
    ];
    client.subagentHistories["sa-1"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-1",
        capabilities: subagentCapabilities({ child_approval: true }),
        item_count: items.length,
        last_sequence: items.length,
      }),
      items,
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Late child approval" }),
    ]);
    renderApp(client);
    await openThread("Late child approval");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    const view = await openChildView(user, "sa-1");
    const itemsBefore = JSON.stringify(
      client.store.getState().hosts[client.hostId]?.subagentItemsByRun?.[
        "sa-1"
      ],
    );

    act(() => {
      client.emit({
        seq: 20,
        stream_id: "thread:thread-1",
        event: {
          type: "subagent_completed",
          thread_id: "thread-1",
          run: subagentRun({
            subagent_id: "sa-1",
            status: "cancelled",
            finished_at: 5_000,
            capabilities: subagentCapabilities({ child_approval: true }),
            item_count: items.length,
            last_sequence: items.length,
          }),
        },
      });
      client.emit({
        seq: 21,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_requested",
          approval: approval({
            approval_id: "child-late",
            subagent_id: "sa-1",
            status: "pending",
          }),
        },
      });
    });

    await waitFor(() =>
      expect(
        within(view).getByText(
          /no longer actionable|run (has )?(already )?ended|no longer pending/i,
        ),
      ).toBeInTheDocument(),
    );
    expect(
      within(view).queryByRole("button", { name: /Approve child-late/i }),
    ).toBeNull();
    const host = client.store.getState().hosts[client.hostId];
    expect(
      host?.subagentRunsByThread?.["thread-1"]?.find(
        (run) => run.subagent_id === "sa-1",
      )?.status,
    ).toBe("cancelled");
    expect(JSON.stringify(host?.subagentItemsByRun?.["sa-1"])).toBe(
      itemsBefore,
    );
  });

  it("AC-024 the child view keeps one primary scroller and a bounded item window", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { title: "Long child history" },
      {
        turns: [
          persistedTurn({ turn_id: "turn-1", assistant_message: "Parent" }),
        ],
        subagents: [subagentSummary({ subagent_id: "sa-long" })],
      },
    );
    const items = Array.from({ length: 200 }, (_, index) =>
      subagentItem(index + 1),
    );
    client.subagentHistories["sa-long"] = subagentHistoryResult(
      subagentRun({
        subagent_id: "sa-long",
        item_count: items.length,
        last_sequence: items.length,
      }),
      items,
    );
    client.http.listThreads.mockResolvedValue([
      thread({ title: "Long child history" }),
    ]);
    renderApp(client);
    await openThread("Long child history");
    expect(await screen.findByText("Parent")).toBeInTheDocument();
    await openChildView(user, "sa-long");

    await waitFor(() =>
      expect(
        document.querySelectorAll("[data-subagent-item]").length,
      ).toBeGreaterThan(0),
    );
    const mounted = document.querySelectorAll("[data-subagent-item]").length;
    expect(mounted, "virtualized or bounded child items").toBeLessThan(200);
    const scrollers = document.querySelectorAll(
      '[data-primary-scroll="true"], [data-testid="virtual-timeline-scroll"]',
    );
    expect(scrollers, "exactly one primary scroll container").toHaveLength(1);
  });
});
