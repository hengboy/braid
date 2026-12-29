import type { BraidStoreApi, BrowserClient } from "@braid/client-runtime";
import type {
  BrowserApproval,
  BrowserHandoff,
  BrowserSession,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  BrowserInlineNotice,
  type BrowserTimelineNotice,
} from "../features/browser/BrowserInlineNotice";

const HOST_ID = "host-1";

function approvalFixture(
  overrides: Partial<BrowserApproval> = {},
): BrowserApproval {
  return {
    approval_id: "approval-1",
    session_id: "session-1",
    thread_id: "thread-1",
    turn_id: null,
    action_kind: "upload_file",
    target_origin: "https://files.example.com",
    payload_summary: {
      filename: "secret.pdf",
      mime: "application/pdf",
      size_bytes: 2048,
    },
    status: "pending",
    decided_by: null,
    created_at: 1,
    decided_at: null,
    ...overrides,
  };
}

function handoffFixture(
  overrides: Partial<BrowserHandoff> = {},
): BrowserHandoff {
  return {
    handoff_id: "handoff-1",
    session_id: "session-1",
    thread_id: "thread-1",
    turn_id: null,
    reason: "请在页面完成登录",
    next_step: "继续提交表单",
    status: "waiting",
    requested_by: "agent-1",
    created_at: 1,
    updated_at: 1,
    expires_at: 10000,
    completed_at: null,
    completed_by: null,
    ...overrides,
  };
}

function sessionFixture(
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    session_id: "session-1",
    space_id: "space-1",
    thread_id: "thread-1",
    target_id: null,
    url: "https://example.com",
    title: "Example",
    status: "waiting_human",
    last_snapshot_id: null,
    favicon_url: null,
    muted: false,
    loading: false,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function createStore() {
  return {
    setBrowserApproval: vi.fn(),
    upsertBrowserSession: vi.fn(),
    setBrowserLease: vi.fn(),
  } as unknown as BraidStoreApi & {
    setBrowserApproval: ReturnType<typeof vi.fn>;
    upsertBrowserSession: ReturnType<typeof vi.fn>;
    setBrowserLease: ReturnType<typeof vi.fn>;
  };
}

function createClient(overrides: Record<string, unknown> = {}) {
  const approval = approvalFixture();
  const session = sessionFixture();
  return {
    respondApproval: vi.fn(async () => ({
      ...approval,
      status: "approved" as const,
      decided_by: "human",
    })),
    completeHandoff: vi.fn(async () => ({
      session: sessionFixture({ status: "active", handoff: null }),
      handoff: handoffFixture({ status: "completed" }),
      lease: null,
    })),
    cancelHandoff: vi.fn(async () => ({
      session: sessionFixture({ status: "idle", handoff: null }),
      handoff: handoffFixture({ status: "cancelled" }),
      lease: null,
    })),
    extendHandoff: vi.fn(async () => ({
      session,
      handoff: handoffFixture({ expires_at: 20000 }),
      lease: null,
    })),
    releaseControl: vi.fn(async () => ({ lease: null })),
    ...overrides,
  } as unknown as BrowserClient & Record<string, ReturnType<typeof vi.fn>>;
}

function renderNotice(
  notice: BrowserTimelineNotice,
  client: BrowserClient | null,
  store = createStore(),
  onOpenBrowser?: () => void,
) {
  render(
    <BrowserInlineNotice
      notice={notice}
      browserClient={client}
      hostId={HOST_ID}
      store={store}
      onOpenBrowser={onOpenBrowser}
    />,
  );
  return store;
}

describe("BrowserInlineNotice", () => {
  it("renders approval inline and sends once, session and deny decisions", async () => {
    const user = userEvent.setup();
    const client = createClient();
    const onOpenBrowser = vi.fn();
    const store = renderNotice(
      {
        kind: "approval",
        sessionId: "session-1",
        approval: approvalFixture(),
      },
      client,
      createStore(),
      onOpenBrowser,
    );

    const root = screen.getByTestId("browser-inline-notice");
    expect(root).toHaveAttribute("data-browser-inline-notice", "approval");
    expect(root).toHaveAttribute("data-session-id", "session-1");
    expect(
      root.querySelector("[data-browser-approval-id='approval-1']"),
    ).not.toBeNull();
    expect(screen.getByText("浏览器操作审批")).toBeInTheDocument();
    expect(screen.getByText("secret.pdf")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "打开浏览器" }));
    expect(onOpenBrowser).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "仅本次允许" }));
    await waitFor(() =>
      expect(client.respondApproval).toHaveBeenLastCalledWith("approval-1", {
        approved: true,
        decided_by: "human",
      }),
    );
    expect(store.setBrowserApproval).toHaveBeenCalledWith(
      HOST_ID,
      expect.objectContaining({
        approval_id: "approval-1",
        status: "approved",
      }),
    );

    await user.click(screen.getByRole("button", { name: "会话允许" }));
    await waitFor(() =>
      expect(client.respondApproval).toHaveBeenLastCalledWith("approval-1", {
        approved: true,
        decided_by: "human:session",
      }),
    );

    await user.click(screen.getByRole("button", { name: "拒绝" }));
    await waitFor(() =>
      expect(client.respondApproval).toHaveBeenLastCalledWith("approval-1", {
        approved: false,
        decided_by: "human",
      }),
    );
  });

  it("shows an inline error when the browser client is missing or the API fails", async () => {
    const user = userEvent.setup();
    const notice: BrowserTimelineNotice = {
      kind: "approval",
      sessionId: "session-1",
      approval: approvalFixture(),
    };
    const view = render(
      <BrowserInlineNotice
        notice={notice}
        browserClient={null}
        hostId={HOST_ID}
        store={createStore()}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Browser client is unavailable.",
    );
    view.unmount();

    const client = createClient({
      respondApproval: vi.fn(async () => {
        throw new Error("approval transport failed");
      }),
    });
    renderNotice(notice, client);
    await user.click(screen.getByRole("button", { name: "仅本次允许" }));
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent(
        "approval transport failed",
      ),
    );
  });

  it("completes, extends and cancels an active handoff inline", async () => {
    const user = userEvent.setup();
    const client = createClient();
    const store = renderNotice(
      {
        kind: "handoff",
        sessionId: "session-1",
        handoff: handoffFixture(),
      },
      client,
    );

    const root = screen.getByTestId("browser-inline-notice");
    expect(root).toHaveAttribute("data-browser-inline-notice", "handoff");
    const card = within(root).getByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "waiting");
    expect(card.className).not.toContain("absolute");
    expect(within(card).getByText("等待你处理")).toBeInTheDocument();
    expect(within(card).getByText("请在页面完成登录")).toBeInTheDocument();
    expect(
      within(card).getByText("完成后 Agent 将继续：继续提交表单"),
    ).toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "关闭协作提示" }),
    ).not.toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "在原生窗口完成" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(card).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    );
    await waitFor(() =>
      expect(client.completeHandoff).toHaveBeenCalledWith("session-1", {
        by: "human",
      }),
    );
    expect(store.upsertBrowserSession).toHaveBeenCalledWith(
      HOST_ID,
      expect.objectContaining({ session_id: "session-1", status: "active" }),
    );
    expect(store.setBrowserLease).toHaveBeenCalledWith(
      HOST_ID,
      "session-1",
      null,
    );

    await user.click(within(card).getByRole("button", { name: "延长等待" }));
    await waitFor(() =>
      expect(client.extendHandoff).toHaveBeenCalledWith("session-1"),
    );
    await user.click(within(card).getByRole("button", { name: "取消交接" }));
    await waitFor(() =>
      expect(client.cancelHandoff).toHaveBeenCalledWith("session-1", {
        by: "human",
      }),
    );
  });

  it("completes a legacy waiting_human session through releaseControl", async () => {
    const user = userEvent.setup();
    const client = createClient();
    const store = renderNotice(
      {
        kind: "handoff",
        sessionId: "session-1",
        legacyWaiting: true,
        session: sessionFixture(),
      },
      client,
    );

    const card = screen.getByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "");
    expect(
      within(card).getByText("需要人工完成验证或登录"),
    ).toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "延长等待" }),
    ).not.toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "取消交接" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(card).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    );
    await waitFor(() =>
      expect(client.releaseControl).toHaveBeenCalledWith("session-1"),
    );
    expect(client.completeHandoff).not.toHaveBeenCalled();
    expect(store.setBrowserLease).toHaveBeenCalledWith(
      HOST_ID,
      "session-1",
      null,
    );
  });

  it("shows the human-processing state and surfaces handoff API errors", async () => {
    const user = userEvent.setup();
    const client = createClient({
      completeHandoff: vi.fn(async () => {
        throw new Error("handoff complete failed");
      }),
    });
    renderNotice(
      {
        kind: "handoff",
        sessionId: "session-1",
        handoff: handoffFixture({
          status: "human_processing",
          reason: "请输入验证码",
        }),
      },
      client,
    );

    const card = screen.getByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "human_processing");
    expect(
      within(card).getByText("你正在处理，完成后交还 Agent"),
    ).toBeInTheDocument();
    expect(within(card).getByText("请输入验证码")).toBeInTheDocument();

    await user.click(
      within(card).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    );
    await waitFor(() =>
      expect(within(card).getByRole("alert")).toHaveTextContent(
        "handoff complete failed",
      ),
    );
  });
});
