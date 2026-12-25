import type { PendingHostApproval } from "@braid/client-runtime";
import type { Approval, Thread } from "@braid/protocol-ts";
import {
  act,
  render,
  renderHook,
  screen,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  APPROVAL_POPOVER_DEBOUNCE_MS,
  type ApprovalPopoverRow,
  buildApprovalPopoverRows,
  shouldPopApprovalPopover,
  useApprovalPopover,
} from "../app/use-approval-popover";
import { ApprovalPopover } from "../features/approval-popover";
import type { HostSwitcherHost } from "../features/hosts";
import type { ApprovalPopoverEntry } from "../platform";

const platformMock = vi.hoisted(() => ({
  getApprovalPopoverState: vi.fn(),
  showApprovalPopover: vi.fn(),
  resizeApprovalPopover: vi.fn(),
  hideApprovalPopover: vi.fn(),
  holdApprovalPopover: vi.fn(),
  openApprovalPopoverEntry: vi.fn(),
  onApprovalOpen: vi.fn(),
}));

vi.mock("../platform", () => ({
  platformMode: "desktop",
  getPlatform: vi.fn(async () => ({
    mode: "desktop",
    getApprovalPopoverState: platformMock.getApprovalPopoverState,
    showApprovalPopover: platformMock.showApprovalPopover,
    resizeApprovalPopover: platformMock.resizeApprovalPopover,
    hideApprovalPopover: platformMock.hideApprovalPopover,
    holdApprovalPopover: platformMock.holdApprovalPopover,
    openApprovalPopoverEntry: platformMock.openApprovalPopoverEntry,
    onApprovalOpen: platformMock.onApprovalOpen,
  })),
}));

const ENTRIES: ApprovalPopoverEntry[] = [
  {
    hostId: "local-host",
    threadId: "thread-1",
    projectId: "proj-1",
    hostName: "Studio Mac",
    title: "Auth refactor",
    detail: "shell: rm -rf /tmp/demo",
  },
  {
    hostId: "remote-1",
    threadId: "thread-2",
    projectId: null,
    hostName: "Build box",
    title: "",
    detail: "Subagent · Read",
  },
];

function row(approvalId: string): ApprovalPopoverRow {
  return {
    approvalId,
    hostId: "host-1",
    threadId: "thread-1",
    projectId: null,
    hostName: "Host",
    title: "",
    detail: "Tool",
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-1",
    thread_id: "thread-1",
    turn_id: "turn-1",
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "shell",
      command: "rm  -rf\n/tmp/demo",
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
    ...overrides,
  };
}

function host(hostId: string, displayName: string): HostSwitcherHost {
  return {
    hostId,
    displayName,
    kind: "local_embedded",
    status: "connected",
    pendingApprovals: 0,
    enabled: true,
  };
}

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Auth refactor",
    status: "waiting_approval",
    provider: "codex",
    provider_session_id: null,
    model: "gpt-5",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    archived_at: null,
    pinned_at: null,
    ...overrides,
  };
}

describe("approval reminder popover", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    platformMock.getApprovalPopoverState.mockResolvedValue(ENTRIES);
    platformMock.showApprovalPopover.mockResolvedValue(undefined);
    platformMock.resizeApprovalPopover.mockResolvedValue(undefined);
    platformMock.hideApprovalPopover.mockResolvedValue(undefined);
    platformMock.holdApprovalPopover.mockResolvedValue(undefined);
    platformMock.openApprovalPopoverEntry.mockResolvedValue(undefined);
    platformMock.onApprovalOpen.mockResolvedValue(() => undefined);
  });

  it("renders every entry with its session title, host and detail", async () => {
    render(<ApprovalPopover />);

    expect(await screen.findByText("Auth refactor")).toBeInTheDocument();
    expect(screen.getByText("2 pending approvals")).toBeInTheDocument();
    // A thread the workbench has not loaded falls back to its detail.
    expect(screen.getByText("Subagent · Read")).toBeInTheDocument();
    expect(screen.getByTestId("approval-popover")).toHaveClass(
      "rounded-xl",
      "bg-background/95",
      "shadow-xl",
      "backdrop-blur",
    );
  });

  it("opens the entry's session when the row is clicked", async () => {
    const user = userEvent.setup();
    render(<ApprovalPopover />);

    await user.click(
      await screen.findByRole("button", { name: /Auth refactor/ }),
    );

    expect(platformMock.openApprovalPopoverEntry).toHaveBeenCalledWith({
      hostId: "local-host",
      threadId: "thread-1",
      projectId: "proj-1",
    });
  });

  it("fits the window to the card that rendered", async () => {
    // jsdom reports a zero-height box for every element, so the card's measured
    // height is stubbed for the whole mount.
    const box = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({
        height: 172,
        width: 360,
        top: 0,
        left: 0,
        bottom: 172,
        right: 360,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      } as DOMRect);
    try {
      render(<ApprovalPopover />);
      await waitFor(() =>
        expect(platformMock.resizeApprovalPopover).toHaveBeenCalledWith(172),
      );
    } finally {
      box.mockRestore();
    }
  });

  it("hides the popover from its close control", async () => {
    const user = userEvent.setup();
    render(<ApprovalPopover />);

    await user.click(
      await screen.findByRole("button", {
        name: "Close approval reminders",
      }),
    );

    expect(platformMock.hideApprovalPopover).toHaveBeenCalledTimes(1);
  });

  it("holds the auto-dismiss countdown while the pointer rests on the card", async () => {
    const user = userEvent.setup();
    render(<ApprovalPopover />);

    const card = await screen.findByTestId("approval-popover");
    await user.hover(card);
    expect(platformMock.holdApprovalPopover).toHaveBeenLastCalledWith(true);

    await user.unhover(card);
    expect(platformMock.holdApprovalPopover).toHaveBeenLastCalledWith(false);
  });

  it("hides an empty popover as soon as it mounts", async () => {
    platformMock.getApprovalPopoverState.mockResolvedValue([]);
    render(<ApprovalPopover />);

    await waitFor(() =>
      expect(platformMock.hideApprovalPopover).toHaveBeenCalledTimes(1),
    );
    expect(screen.queryByTestId("approval-popover")).toBeNull();
  });
});

describe("approval popover debounce", () => {
  it("pops only when an approval id was never shown", () => {
    const shown = new Set(["approval-1"]);
    expect(shouldPopApprovalPopover(shown, [])).toBe(false);
    expect(shouldPopApprovalPopover(new Set(), [row("approval-1")])).toBe(true);
    // The same batch never pops twice.
    expect(shouldPopApprovalPopover(shown, [row("approval-1")])).toBe(false);
    // A surviving shown id with a fresh one still pops.
    expect(
      shouldPopApprovalPopover(shown, [row("approval-1"), row("approval-2")]),
    ).toBe(true);
    // Resolving an approval shrinks the set without popping.
    expect(
      shouldPopApprovalPopover(new Set(["approval-1", "approval-2"]), [
        row("approval-1"),
      ]),
    ).toBe(false);
  });

  it("shows one card per new batch after the debounce, never for a resolved one", async () => {
    vi.useFakeTimers();
    try {
      const manager = { pendingApprovals: () => [] as PendingHostApproval[] };
      const { rerender, unmount } = renderHook(
        ({ entries }: { entries: ApprovalPopoverRow[] }) =>
          useApprovalPopover({ manager, entries }),
        { initialProps: { entries: [row("approval-1")] } },
      );

      await act(async () => {
        await vi.advanceTimersByTimeAsync(APPROVAL_POPOVER_DEBOUNCE_MS);
      });
      expect(platformMock.showApprovalPopover).toHaveBeenCalledTimes(1);
      expect(platformMock.showApprovalPopover).toHaveBeenLastCalledWith([
        expect.objectContaining({ hostId: "host-1", threadId: "thread-1" }),
      ]);

      // The same batch never pops again, even as a new array.
      rerender({ entries: [row("approval-1")] });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(APPROVAL_POPOVER_DEBOUNCE_MS);
      });
      expect(platformMock.showApprovalPopover).toHaveBeenCalledTimes(1);

      // A second approval pops the whole current batch once.
      rerender({ entries: [row("approval-1"), row("approval-2")] });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(APPROVAL_POPOVER_DEBOUNCE_MS);
      });
      expect(platformMock.showApprovalPopover).toHaveBeenCalledTimes(2);
      expect(platformMock.showApprovalPopover.mock.lastCall?.[0]).toHaveLength(
        2,
      );

      // Resolving approvals never pops.
      rerender({ entries: [row("approval-1")] });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(APPROVAL_POPOVER_DEBOUNCE_MS);
      });
      rerender({ entries: [] });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(APPROVAL_POPOVER_DEBOUNCE_MS);
      });
      expect(platformMock.showApprovalPopover).toHaveBeenCalledTimes(2);
      // The last approval resolving retires the card it left behind.
      expect(platformMock.hideApprovalPopover).toHaveBeenCalledTimes(1);

      unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("approval popover rows", () => {
  it("names the host, title and project of a listed thread", () => {
    const rows = buildApprovalPopoverRows({
      pending: [{ hostId: "host-1", approval: approval() }],
      hosts: [host("host-1", "Studio Mac")],
      threads: [thread()],
    });

    expect(rows).toEqual([
      expect.objectContaining({
        approvalId: "approval-1",
        hostId: "host-1",
        threadId: "thread-1",
        projectId: "proj-1",
        hostName: "Studio Mac",
        title: "Auth refactor",
        detail: "shell: rm -rf /tmp/demo",
      }),
    ]);
  });

  it("falls back to the host id and an empty title for an unknown thread", () => {
    const rows = buildApprovalPopoverRows({
      pending: [{ hostId: "host-9", approval: approval() }],
      hosts: [],
      threads: [],
    });

    expect(rows[0]).toEqual(
      expect.objectContaining({
        hostName: "host-9",
        title: "",
        projectId: null,
      }),
    );
  });

  it("prefixes a subagent tool approval and defaults an unnamed tool", () => {
    const rows = buildApprovalPopoverRows({
      pending: [
        {
          hostId: "host-1",
          approval: approval({
            approval_id: "approval-sub",
            subagent_id: "subagent-1",
            request: { tool_name: null, command: null, payload: null },
          }),
        },
      ],
      hosts: [],
      threads: [],
    });

    expect(rows[0]?.detail).toBe("Subagent · Tool");
  });

  it("describes a structured question and appends the question count", () => {
    const rows = buildApprovalPopoverRows({
      pending: [
        {
          hostId: "host-1",
          approval: approval({
            kind: "user_input_question",
            request: {
              tool_name: null,
              command: null,
              payload: {
                questions: [
                  { header: "  Which   environment? " },
                  { header: "Why" },
                ],
              },
            },
          }),
        },
      ],
      hosts: [],
      threads: [],
    });

    expect(rows[0]?.detail).toBe("Which environment? (2 questions)");
  });

  it("falls back to the review copy when a question carries no text", () => {
    const rows = buildApprovalPopoverRows({
      pending: [
        {
          hostId: "host-1",
          approval: approval({
            kind: "user_input_question",
            request: { tool_name: null, command: null, payload: null },
          }),
        },
      ],
      hosts: [],
      threads: [],
    });

    expect(rows[0]?.detail).toBe("Open Braid to review the approval");
  });
});
