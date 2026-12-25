import { type BraidStoreApi, createBraidStore } from "@braid/client-runtime";
import type {
  Approval,
  EventEnvelope,
  Project,
  ServerEvent,
  Thread,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { NotificationCenter } from "../features/notifications";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";

function projectRow(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function threadRow(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Auth refactor",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function approvalEvent(approvalId: string, threadId = "thread-1"): ServerEvent {
  const approval: Approval = {
    approval_id: approvalId,
    thread_id: threadId,
    turn_id: "turn-1",
    kind: "tool_approval",
    status: "pending",
    request: { tool_name: "bash", command: "ls", payload: null },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
  return { type: "approval_requested", approval };
}

function seededStore(): BraidStoreApi {
  const store = createBraidStore();
  store.setHostDescriptor(
    "hostA",
    makeHostDescriptor({ host_id: "hostA", display_name: "Studio Mac" }),
  );
  store.setProjects("hostA", [projectRow("proj-1", "Braid")]);
  store.setThreads("hostA", "proj-1", [threadRow()]);
  store.setHostDescriptor(
    "hostB",
    makeHostDescriptor({
      host_id: "hostB",
      display_name: "Build Box",
      kind: "remote_headless",
    }),
  );
  store.setProjects("hostB", [projectRow("proj-2", "Ops")]);
  store.setThreads("hostB", "proj-2", [
    threadRow({
      thread_id: "thread-2",
      project_id: "proj-2",
      title: "Release check",
    }),
  ]);
  return store;
}

function envelope(
  seq: number,
  streamId: string,
  event: ServerEvent,
  hookEventId: string,
): EventEnvelope {
  return { seq, stream_id: streamId, event, hook_event_id: hookEventId };
}

function renderCenter(
  store: BraidStoreApi,
  props: Partial<Parameters<typeof NotificationCenter>[0]> = {},
) {
  return render(
    <I18nProvider language="en">
      <NotificationCenter store={store} {...props} />
    </I18nProvider>,
  );
}

describe("NotificationCenter", () => {
  it("shows an empty state and opens and closes through Escape", async () => {
    const store = seededStore();
    renderCenter(store);

    const trigger = screen.getByRole("button", { name: "Notifications" });
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();
    fireEvent.click(trigger);
    const dialog = screen.getByRole("dialog", { name: "Notifications" });
    expect(within(dialog).getByTestId("notification-empty")).toHaveTextContent(
      "No notifications yet.",
    );
    expect(within(dialog).getByTestId("notification-mark-read")).toBeDisabled();
    expect(within(dialog).getByTestId("notification-clear")).toBeDisabled();

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Notifications" }),
      ).not.toBeInTheDocument(),
    );
  });

  it("lists local and remote attention events with unread count and context labels", () => {
    const store = seededStore();
    renderCenter(store);
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();

    act(() => {
      store.applyEvents("hostA", [
        envelope(
          1,
          "thread:thread-1",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
      ]);
      store.applyEvents("hostB", [
        envelope(
          2,
          "thread:thread-2",
          {
            type: "auth_required",
            thread_id: "thread-2",
            provider: "codex",
            message: "Sign in again",
          },
          "auth.required:thread-2:codex:2",
        ),
      ]);
    });

    expect(screen.getByTestId("notification-unread-badge")).toHaveTextContent(
      "2",
    );
    const trigger = screen.getByRole("button", {
      name: "Notifications (2 unread)",
    });
    fireEvent.click(trigger);
    const dialog = screen.getByRole("dialog", { name: "Notifications" });
    const rows = within(dialog).getAllByTestId("notification-row");
    expect(rows).toHaveLength(2);
    // Newest event first.
    expect(rows[0]).toHaveTextContent("Authentication required");
    expect(rows[0]).toHaveTextContent("Build Box");
    expect(rows[0]).toHaveTextContent("Ops");
    expect(rows[0]).toHaveTextContent("Release check");
    expect(rows[0]).toHaveTextContent("Provider: codex");
    expect(rows[0]).toHaveTextContent("Sign in again");
    expect(rows[1]).toHaveTextContent("Approval requested");
    expect(rows[1]).toHaveTextContent("Studio Mac");
    expect(rows[1]).toHaveTextContent("Braid");
    expect(rows[1]).toHaveTextContent("Auth refactor");
    expect(rows[1]).toHaveTextContent("Tool: bash");
    expect(rows[1]).toHaveAttribute("data-unread", "true");
    expect(rows[1]).toHaveTextContent("Unread");
    const times = within(dialog).getAllByTestId("notification-time");
    expect(times).toHaveLength(2);
    expect(times[0]).toHaveAttribute("datetime");
    expect(
      within(dialog).getByTestId("notification-panel-unread"),
    ).toHaveTextContent("2 unread");
  });

  it("does not repeat a deduplicated attention delivery", () => {
    const store = seededStore();
    renderCenter(store);
    act(() => {
      store.applyEvents("hostA", [
        envelope(
          4,
          "thread:thread-1",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
        envelope(
          4,
          "host:hostA",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
      ]);
      store.applyEvents("hostA", [
        envelope(
          4,
          "thread:thread-1",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
      ]);
    });

    expect(screen.getByTestId("notification-unread-badge")).toHaveTextContent(
      "1",
    );
    fireEvent.click(
      screen.getByRole("button", { name: "Notifications (1 unread)" }),
    );
    expect(screen.getAllByTestId("notification-row")).toHaveLength(1);
  });

  it("marks all read, clears locally and accepts later events again", () => {
    const store = seededStore();
    renderCenter(store);
    act(() => {
      store.applyEvents("hostA", [
        envelope(
          1,
          "thread:thread-1",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
        envelope(
          2,
          "thread:thread-1",
          approvalEvent("a-2"),
          "approval.waiting:a-2:pending",
        ),
      ]);
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Notifications (2 unread)" }),
    );
    const dialog = screen.getByRole("dialog", { name: "Notifications" });
    fireEvent.click(within(dialog).getByTestId("notification-mark-read"));
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();
    expect(within(dialog).getAllByTestId("notification-row")).toHaveLength(2);
    for (const row of within(dialog).getAllByTestId("notification-row")) {
      expect(row).toHaveAttribute("data-unread", "false");
    }

    fireEvent.click(within(dialog).getByTestId("notification-clear"));
    expect(
      within(dialog).getByTestId("notification-empty"),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();

    act(() => {
      store.applyEvents("hostA", [
        envelope(
          3,
          "thread:thread-1",
          approvalEvent("a-3"),
          "approval.waiting:a-3:pending",
        ),
      ]);
    });
    expect(screen.getByTestId("notification-unread-badge")).toHaveTextContent(
      "1",
    );
    expect(within(dialog).getAllByTestId("notification-row")).toHaveLength(1);
    expect(
      within(dialog).getAllByTestId("notification-row")[0],
    ).toHaveTextContent("Approval requested");
  });

  it("marks a row read and opens its resolved thread target", () => {
    const store = seededStore();
    const onOpenThread = vi.fn();
    renderCenter(store, { onOpenThread });
    act(() => {
      store.applyEvents("hostA", [
        envelope(
          1,
          "thread:thread-1",
          approvalEvent("a-1"),
          "approval.waiting:a-1:pending",
        ),
      ]);
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Notifications (1 unread)" }),
    );
    const firstRow = screen.getAllByTestId("notification-row")[0];
    fireEvent.click(within(firstRow).getByRole("button"));
    expect(onOpenThread).toHaveBeenCalledWith({
      hostId: "hostA",
      threadId: "thread-1",
      projectId: "proj-1",
    });
    expect(screen.queryByRole("dialog", { name: "Notifications" })).toBeNull();
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();
  });

  it("shows unavailable targets clearly without inventing a navigation", () => {
    const store = seededStore();
    const onOpenThread = vi.fn();
    renderCenter(store, { onOpenThread });
    act(() => {
      store.applyEvents("hostA", [
        envelope(
          1,
          "thread:thread-1",
          approvalEvent("a-missing", "missing-thread"),
          "approval.waiting:a-missing:pending",
        ),
        envelope(
          2,
          "host:hostA",
          {
            type: "collab_guardrail_blocked",
            run_id: "run-1",
            reason: "policy",
            detail: "blocked write",
          },
          "collab.guardrail_blocked:run-1:policy:2",
        ),
      ]);
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Notifications (2 unread)" }),
    );
    const rows = screen.getAllByTestId("notification-row");
    expect(rows[0]).toHaveTextContent("Collaboration guardrail blocked");
    expect(rows[0]).toHaveTextContent("No linked thread");
    expect(rows[0]).toHaveTextContent("Reason: policy");
    expect(rows[0]).toHaveTextContent("blocked write");
    expect(rows[1]).toHaveTextContent("Thread unavailable");
    fireEvent.click(within(rows[0]).getByRole("button"));
    fireEvent.click(within(rows[1]).getByRole("button"));
    expect(onOpenThread).not.toHaveBeenCalled();
    expect(screen.queryByTestId("notification-unread-badge")).toBeNull();
  });

  it("unsubscribes its onAttention listener on unmount", () => {
    const store = seededStore();
    const unsubscribe = vi.fn();
    const onAttention = vi.fn(() => unsubscribe);
    store.onAttention = onAttention;
    const view = renderCenter(store);
    expect(onAttention).toHaveBeenCalledTimes(1);
    view.unmount();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });

  it("shows offline, connecting and error degradation states", () => {
    const store = seededStore();
    const { rerender } = render(
      <I18nProvider language="en">
        <NotificationCenter
          store={store}
          hostNames={{ hostA: "Studio Mac" }}
          hostStatuses={{ hostA: "offline" }}
        />
      </I18nProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Notifications" }));
    expect(screen.getByTestId("notification-status")).toHaveTextContent(
      "Offline — notifications from Studio Mac may be delayed until they reconnect.",
    );
    expect(screen.getByTestId("notification-empty")).toHaveTextContent(
      "Notifications are unavailable while hosts are offline or reconnecting.",
    );

    rerender(
      <I18nProvider language="en">
        <NotificationCenter
          store={store}
          hostNames={{ hostA: "Studio Mac" }}
          hostStatuses={{ hostA: "connecting" }}
          error="attention stream interrupted"
        />
      </I18nProvider>,
    );
    expect(screen.getByTestId("notification-status")).toHaveTextContent(
      "Connecting — notifications will appear once hosts connect.",
    );
    expect(screen.getByTestId("notification-error")).toHaveTextContent(
      "attention stream interrupted",
    );
    expect(screen.getByTestId("notification-empty")).toHaveTextContent(
      "Connecting to hosts…",
    );
  });

  it("renders Chinese copy for the notification center", () => {
    const store = seededStore();
    render(
      <I18nProvider language="zh">
        <NotificationCenter store={store} />
      </I18nProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "通知" }));
    expect(screen.getByTestId("notification-empty")).toHaveTextContent(
      "暂无通知。",
    );
    expect(
      screen.getByRole("button", { name: "全部标为已读" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "关闭通知" }),
    ).toBeInTheDocument();
  });
});
