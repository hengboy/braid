import type { Activity, WorktreeSetupAction } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { WorktreeSetupCard } from "@/features/thread/WorktreeSetupCard";
import { I18nProvider, type Language } from "@/lib/i18n";

function setupAction(
  overrides: Partial<WorktreeSetupAction> = {},
): WorktreeSetupAction {
  const actionId = overrides.action_id ?? "install";
  return {
    action_id: actionId,
    commands: [
      {
        action_id: actionId,
        command: "npm install",
        args: [],
        cwd: ".",
        env: {},
      },
    ],
    status: "running",
    pty_session_id: "pty-setup-run",
    output_available: true,
    reason: null,
    ...overrides,
  };
}

function setupActivity(actions: WorktreeSetupAction[]): Activity {
  return {
    activity_id: "act-worktree-setup",
    thread_id: "thread-1",
    turn_id: null,
    kind: "worktree_setup",
    summary: "Worktree setup",
    payload: {
      branch: "braid/setup-card",
      base_branch: "main",
      path: "/worktrees/braid/setup-card",
      setup_actions: actions,
    },
    created_at: 10,
  };
}

describe("worktree setup i18n", () => {
  it("keeps the setup-tail watch subscribed across a language switch", async () => {
    const user = userEvent.setup();
    const cleanup = vi.fn();
    const onWatchTail = vi.fn(() => cleanup);
    const activity = setupActivity([
      setupAction({ action_id: "install", status: "running" }),
    ]);
    const tree = (language: Language) => (
      <I18nProvider language={language}>
        <WorktreeSetupCard activity={activity} onWatchTail={onWatchTail} />
      </I18nProvider>
    );

    const { rerender } = render(tree("en"));
    expect(screen.getByText("Worktree setup")).toBeInTheDocument();
    expect(screen.getByText("In progress")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Show tail" }));
    expect(onWatchTail).toHaveBeenCalledTimes(1);
    expect(onWatchTail).toHaveBeenCalledWith(
      "pty-setup-run",
      expect.any(Function),
    );
    expect(cleanup).not.toHaveBeenCalled();

    rerender(tree("zh"));
    expect(screen.getByText("工作树设置")).toBeInTheDocument();
    expect(screen.getByText("进行中")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "隐藏输出" }),
    ).toBeInTheDocument();
    expect(onWatchTail).toHaveBeenCalledTimes(1);
    expect(cleanup).not.toHaveBeenCalled();
  });

  it("retranslates the setup-tail fallback error without re-subscribing", async () => {
    const user = userEvent.setup();
    const onWatchTail = vi.fn(() => {
      throw new Error();
    });
    const activity = setupActivity([
      setupAction({ action_id: "install", status: "running" }),
    ]);
    const tree = (language: Language) => (
      <I18nProvider language={language}>
        <WorktreeSetupCard activity={activity} onWatchTail={onWatchTail} />
      </I18nProvider>
    );

    const { rerender } = render(tree("en"));
    await user.click(screen.getByRole("button", { name: "Show tail" }));
    expect(onWatchTail).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("alert")).toHaveTextContent(
      "The setup output tail could not be read.",
    );

    rerender(tree("zh"));
    expect(screen.getByRole("alert")).toHaveTextContent("无法读取设置输出。");
    expect(onWatchTail).toHaveBeenCalledTimes(1);
  });

  it("keeps a host setup-tail error message verbatim across a language switch", async () => {
    const user = userEvent.setup();
    const onWatchTail = vi.fn(() => {
      throw new Error("pty socket closed");
    });
    const activity = setupActivity([
      setupAction({ action_id: "install", status: "running" }),
    ]);
    const tree = (language: Language) => (
      <I18nProvider language={language}>
        <WorktreeSetupCard activity={activity} onWatchTail={onWatchTail} />
      </I18nProvider>
    );

    const { rerender } = render(tree("en"));
    await user.click(screen.getByRole("button", { name: "Show tail" }));
    expect(screen.getByRole("alert")).toHaveTextContent("pty socket closed");

    rerender(tree("zh"));
    expect(screen.getByRole("alert")).toHaveTextContent("pty socket closed");
    expect(onWatchTail).toHaveBeenCalledTimes(1);
  });
});
