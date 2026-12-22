import type { Project, Thread, Turn } from "@braid/protocol-ts";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";

function project(projectId = "proj-1", name = "braid"): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Cached conversation",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: null,
    user_message: { text: "cached question", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
    assistant_message: "cached answer",
    ...overrides,
  };
}

function baseProps() {
  return {
    descriptor: makeHostDescriptor(),
    queuedTurns: [],
    approvals: [],
    onComposerSubmit: vi.fn(),
    onCommand: vi.fn(),
    onGetBlob: vi.fn(async () => new Blob()),
    reviewOpen: false,
    onToggleReview: vi.fn(),
  };
}

describe("offline read-only ThreadWorkspace", () => {
  it("locks the thread composer while keeping the title, timeline and stale indicator", () => {
    render(
      <ThreadWorkspace
        {...baseProps()}
        thread={thread()}
        turns={[turn()]}
        projectName="braid"
        projectId="proj-1"
        stepsStale
        offlineReadOnly
      />,
    );

    expect(
      screen.getByRole("heading", { name: "Cached conversation" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("virtual-timeline-scroll")).toBeInTheDocument();
    expect(
      screen.getByTestId("session-context-tasks-stale"),
    ).toBeInTheDocument();

    const notice = screen.getByTestId("offline-readonly-notice");
    expect(notice).toHaveAttribute("role", "status");
    expect(notice).toHaveTextContent(
      "Host is offline. This conversation is read-only; reconnect to continue.",
    );
    expect(screen.getByTestId("offline-readonly-banner")).toBeInTheDocument();

    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /^Send/ })).toBeNull();
  });

  it("locks the draft composer with the same read-only notice", () => {
    render(
      <ThreadWorkspace
        {...baseProps()}
        turns={[]}
        projects={[project()]}
        projectName="braid"
        projectId="proj-1"
        selectedProjectId="proj-1"
        offlineReadOnly
      />,
    );

    expect(screen.getByTestId("offline-readonly-notice")).toHaveTextContent(
      "Host is offline. This conversation is read-only; reconnect to continue.",
    );
    expect(screen.getByTestId("offline-readonly-banner")).toBeInTheDocument();
    expect(
      screen.getByText("What should we build in braid?"),
    ).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /^Send/ })).toBeNull();
  });

  it("renders the thread composer and no offline notice in normal mode", () => {
    render(
      <ThreadWorkspace
        {...baseProps()}
        thread={thread()}
        turns={[turn()]}
        projectName="braid"
        projectId="proj-1"
        offlineReadOnly={false}
      />,
    );

    expect(
      screen.getByRole("textbox", { name: "Message" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("offline-readonly-notice")).toBeNull();
    expect(screen.queryByTestId("offline-readonly-banner")).toBeNull();
  });

  it("renders the draft composer and no offline notice in normal mode", () => {
    render(
      <ThreadWorkspace
        {...baseProps()}
        turns={[]}
        projects={[project()]}
        projectName="braid"
        projectId="proj-1"
        selectedProjectId="proj-1"
      />,
    );

    expect(
      screen.getByRole("textbox", { name: "Message" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("offline-readonly-notice")).toBeNull();
    expect(screen.queryByTestId("offline-readonly-banner")).toBeNull();
  });

  it("hides Retry and blocks submission for a failed turn while offline", () => {
    const onComposerSubmit = vi.fn();
    const failed = turn({
      status: "failed",
      error_code: "provider_error",
      error_message: "Rate limit exceeded",
    });
    render(
      <ThreadWorkspace
        {...baseProps()}
        onComposerSubmit={onComposerSubmit}
        thread={thread()}
        turns={[failed]}
        projectName="braid"
        projectId="proj-1"
        offlineReadOnly
      />,
    );

    expect(screen.getByTestId("turn-error-card")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(onComposerSubmit).not.toHaveBeenCalled();
  });

  it("still offers Retry on a failed turn in normal mode", async () => {
    const onComposerSubmit = vi.fn();
    const failed = turn({
      status: "failed",
      error_code: "provider_error",
      error_message: "Rate limit exceeded",
    });
    render(
      <ThreadWorkspace
        {...baseProps()}
        onComposerSubmit={onComposerSubmit}
        thread={thread()}
        turns={[failed]}
        projectName="braid"
        projectId="proj-1"
        offlineReadOnly={false}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(onComposerSubmit).toHaveBeenCalledTimes(1));
    expect(onComposerSubmit.mock.calls[0]?.[0]).toMatchObject({
      text: "cached question",
    });
  });
});
