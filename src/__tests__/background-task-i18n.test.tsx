import type { BackgroundTaskSummary } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { BackgroundTaskStatusIcon } from "@/components/agentic/background-task-status-icon";
import { BackgroundTaskPane } from "@/features/review/BackgroundTaskPane";
import {
  backgroundTaskCategoryLabel,
  backgroundTaskClassName,
  backgroundTaskSourceLabel,
  backgroundTaskStatusSummary,
  backgroundTaskWakePolicyLabel,
  isHostServiceTask,
} from "@/lib/background-tasks";
import { I18nProvider, type Translate, translate } from "@/lib/i18n";

function task(
  overrides: Partial<BackgroundTaskSummary> = {},
): BackgroundTaskSummary {
  return {
    task_id: "bg-1",
    thread_id: "thread-1",
    turn_id: "turn-1",
    turn_ordinal: 1,
    kind: "local_service",
    source: "provider_tool",
    status: "completed",
    title: "Dev server",
    badge: null,
    command: "pnpm dev",
    cwd: "/work/braid",
    output_preview: null,
    output_blob_sha256: null,
    output_truncated: false,
    exit_code: 0,
    returned_to_session: false,
    can_cancel: false,
    class: "service",
    wake_policy: "notify_only",
    service_url: null,
    service_ready: false,
    started_at: 1_000,
    finished_at: 5_000,
    updated_at: 5_000,
    ...overrides,
  };
}

const zhT: Translate = (source, vars) => translate("zh", source, vars);

describe("background task i18n", () => {
  it("localizes the pane labels in zh and keeps a custom host badge verbatim", () => {
    const { rerender } = render(
      <I18nProvider language="zh">
        <BackgroundTaskPane task={task()} />
      </I18nProvider>,
    );
    expect(screen.getByTestId("background-task-status")).toHaveTextContent(
      "已完成 · 退出码 0",
    );
    expect(screen.getByTestId("background-task-category")).toHaveTextContent(
      "本地服务",
    );
    expect(screen.getByTestId("background-task-source")).toHaveTextContent(
      "提供方工具",
    );
    expect(screen.getByTestId("background-task-class")).toHaveTextContent(
      "常驻服务",
    );
    expect(screen.getByTestId("background-task-wake-policy")).toHaveTextContent(
      "仅通知",
    );

    rerender(
      <I18nProvider language="zh">
        <BackgroundTaskPane
          task={task({
            badge: "Custom host badge",
            status: "failed",
            exit_code: 2,
          })}
        />
      </I18nProvider>,
    );
    expect(screen.getByTestId("background-task-status")).toHaveTextContent(
      "失败 · 退出码 2",
    );
    expect(screen.getByTestId("background-task-category")).toHaveTextContent(
      "Custom host badge",
    );
  });

  it("localizes direct helper calls when given t and defaults to English without it", () => {
    expect(
      backgroundTaskStatusSummary({ status: "completed", exit_code: 0 }, zhT)
        .label,
    ).toBe("已完成 · 退出码 0");
    expect(
      backgroundTaskCategoryLabel({ badge: null, kind: "script" }, zhT),
    ).toBe("脚本");
    expect(backgroundTaskSourceLabel("unknown", zhT)).toBe("未知来源");
    expect(backgroundTaskClassName("service", zhT)).toBe("常驻服务");
    expect(backgroundTaskClassName("task", zhT)).toBe("任务");
    expect(backgroundTaskClassName("host_service", zhT)).toBe("宿主服务");
    expect(backgroundTaskClassName("unknown", zhT)).toBe("任务");
    expect(backgroundTaskWakePolicyLabel("never", zhT)).toBe("永不唤醒");
    expect(backgroundTaskWakePolicyLabel("notify_only", zhT)).toBe("仅通知");
    expect(backgroundTaskWakePolicyLabel("on_completion", zhT)).toBe(
      "完成时唤醒",
    );
    expect(backgroundTaskWakePolicyLabel("on_failure", zhT)).toBe("失败时唤醒");
    expect(backgroundTaskWakePolicyLabel("unknown", zhT)).toBe("未知");
    expect(backgroundTaskSourceLabel("host_service", zhT)).toBe("宿主服务");
    expect(
      isHostServiceTask({ class: "host_service", source: "provider_tool" }),
    ).toBe(true);
    expect(isHostServiceTask({ class: "task", source: "host_service" })).toBe(
      true,
    );
    expect(isHostServiceTask({ class: "task", source: "provider_tool" })).toBe(
      false,
    );

    expect(
      backgroundTaskStatusSummary({ status: "running", exit_code: null }).label,
    ).toBe("Running");
    expect(backgroundTaskCategoryLabel({ badge: null, kind: "script" })).toBe(
      "Script",
    );
    expect(backgroundTaskSourceLabel("provider_job")).toBe("Provider job");
    expect(backgroundTaskSourceLabel("host_service")).toBe("Host service");
    expect(backgroundTaskClassName("service")).toBe("Service");
    expect(backgroundTaskClassName("host_service")).toBe("Host service");
    expect(backgroundTaskClassName("unknown")).toBe("Task");
    expect(backgroundTaskWakePolicyLabel("never")).toBe("Never");
    expect(backgroundTaskWakePolicyLabel("notify_only")).toBe("Notify only");
    expect(backgroundTaskWakePolicyLabel("on_completion")).toBe(
      "On completion",
    );
    expect(backgroundTaskWakePolicyLabel("on_failure")).toBe("On failure");
    expect(backgroundTaskWakePolicyLabel("unknown")).toBe("Unknown");
  });
});

describe("BackgroundTaskStatusIcon", () => {
  it("maps every task status onto the shared status ring", () => {
    const expected = [
      ["running", "running", true],
      ["completed", "done", false],
      ["failed", "failed", false],
      ["cancelled", "interrupted", false],
      ["unknown", "unknown", false],
    ] as const;
    for (const [status, kind, spinning] of expected) {
      const { container, unmount } = render(
        <BackgroundTaskStatusIcon status={status} />,
      );
      const root = container.firstElementChild as HTMLElement;
      expect(root).toHaveAttribute("data-status-ring", kind);
      expect(root.style.width).toBe("12px");
      expect(root.querySelector(".braid-status-spin") !== null).toBe(spinning);
      unmount();
    }

    const { container } = render(
      <BackgroundTaskStatusIcon status="running" size="xs" />,
    );
    expect((container.firstElementChild as HTMLElement).style.width).toBe(
      "10px",
    );
  });
});
