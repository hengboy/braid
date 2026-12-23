import type { Turn, TurnWaitSummary } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

function makeTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "running",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    reasoning_effort: "high",
    user_message: {
      text: "Wait for the background work",
      attachments: [],
    },
    usage: null,
    error_code: null,
    error_message: null,
    wait: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: null,
    assistant_message: null,
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: [],
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function makeWait(overrides: Partial<TurnWaitSummary> = {}): TurnWaitSummary {
  return {
    wait_id: "wait-1",
    kind: "subagent",
    summary: "2 subagents still running",
    started_at: 1_700_000_002_000,
    last_activity_at: 1_700_000_003_000,
    deadline_at: 1_700_003_602_000,
    ...overrides,
  };
}

describe("timeline wait notice", () => {
  it("renders a subagent wait notice on an active turn", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "running",
            wait: makeWait({ kind: "subagent" }),
          }),
        ]}
      />,
    );

    const notice = container.querySelector('[data-turn-wait="subagent"]');
    expect(notice).not.toBeNull();
    expect(notice).toHaveAttribute("role", "status");
    expect(notice?.textContent).toContain("Waiting for subagent");
    expect(notice?.textContent).toContain("2 subagents still running");
  });

  it("labels a background command wait", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "waiting_approval",
            wait: makeWait({
              kind: "background_command",
              summary: "pnpm dev is still running",
            }),
          }),
        ]}
      />,
    );

    const notice = container.querySelector(
      '[data-turn-wait="background_command"]',
    );
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain("Waiting for background command");
    expect(notice?.textContent).toContain("pnpm dev is still running");
  });

  it("does not render a stale wait on a completed turn", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "completed",
            finished_at: 1_700_000_012_000,
            wait: makeWait(),
          }),
        ]}
      />,
    );

    expect(container.querySelector("[data-turn-wait]")).toBeNull();
    expect(screen.queryByText("Waiting for subagent")).toBeNull();
  });

  it("falls back to the generic label for an unknown wait kind", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "running",
            wait: makeWait({ kind: "unknown", summary: "Background work" }),
          }),
        ]}
      />,
    );

    const notice = container.querySelector('[data-turn-wait="unknown"]');
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain("Waiting for background work");
    expect(notice?.textContent).toContain("Background work");
  });
});
