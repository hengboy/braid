import type { Turn } from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

function makeTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "failed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    reasoning_effort: "high",
    user_message: {
      text: "Implement the timeline error card",
      attachments: [],
    },
    usage: null,
    error_code: null,
    error_message: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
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

function stubClipboard() {
  const writeText = vi.fn(async (_text: string): Promise<void> => {});
  const original = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return {
    writeText,
    restore: () => {
      if (original) {
        Object.defineProperty(navigator, "clipboard", original);
      } else {
        Reflect.deleteProperty(navigator, "clipboard");
      }
    },
  };
}

describe("timeline failed-turn error card", () => {
  it("renders the collapsed card, expands details, copies reason and report, and collapses", async () => {
    const user = userEvent.setup();
    const clipboard = stubClipboard();
    const turn = makeTurn({
      ordinal: 2,
      provider: "anthropic",
      model: "claude-opus-4",
      error_code: "provider_error",
      error_message: "Rate limit exceeded: retry later\nSecond line details",
    });

    try {
      render(<VirtualTimeline turns={[turn]} threadTitle="Fix failed turn" />);

      const card = screen.getByTestId("turn-error-card");
      expect(card).toHaveAttribute("data-turn-id", "turn-1");
      expect(card.textContent).toContain("ERROR");
      expect(screen.getByTestId("turn-error-reason").textContent).toBe(
        "Rate limit exceeded: retry later",
      );
      expect(card.textContent).toContain("Turn 2");
      expect(card.textContent).not.toContain("Second line details");
      expect(screen.queryByTestId("turn-error-details")).toBeNull();

      const toggle = within(card).getByRole("button", { name: "Show details" });
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      await user.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "true");
      expect(toggle).toHaveTextContent("Hide details");

      const details = screen.getByTestId("turn-error-details");
      const isoTime = new Date(turn.finished_at as number).toISOString();
      expect(details.textContent).toContain("Error code");
      expect(details.textContent).toContain("provider_error");
      expect(details.textContent).toContain(isoTime);
      expect(details.textContent).toContain("Turn 2");
      expect(details.textContent).toContain("anthropic");
      expect(details.textContent).toContain("claude-opus-4");
      expect(details.textContent).toContain(
        "Rate limit exceeded: retry later\nSecond line details",
      );
      expect(details.textContent).toContain(
        "Details come from the failure record persisted by the host.",
      );

      await user.click(
        within(card).getByRole("button", { name: "Copy reason" }),
      );
      expect(clipboard.writeText).toHaveBeenLastCalledWith(
        "Rate limit exceeded: retry later",
      );

      const expectedReport = [
        "Session: Fix failed turn",
        "Reason: Rate limit exceeded: retry later",
        "Error code: provider_error",
        `Time: ${isoTime}`,
        "Turn: 2",
        "Provider: anthropic",
        "Model: claude-opus-4",
        "Raw error:",
        "Rate limit exceeded: retry later\nSecond line details",
      ].join("\n");
      await user.click(within(card).getByRole("button", { name: "Copy all" }));
      expect(clipboard.writeText).toHaveBeenLastCalledWith(expectedReport);

      await user.click(toggle);
      expect(toggle).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByTestId("turn-error-details")).toBeNull();
    } finally {
      clipboard.restore();
    }
  });

  it("shows the legacy fallback when only an error code survived", () => {
    render(
      <VirtualTimeline
        turns={[
          makeTurn({
            turn_id: "turn-legacy",
            error_code: "rate_limited",
            error_message: null,
          }),
        ]}
      />,
    );

    const card = screen.getByTestId("turn-error-card");
    expect(card.textContent).toContain(
      "This failure happened before failure reasons were recorded, so only the error code was kept.",
    );
  });

  it("shows the no-reason fallback when neither code nor message exists", () => {
    render(
      <VirtualTimeline
        turns={[
          makeTurn({
            turn_id: "turn-bare",
            error_code: null,
            error_message: null,
          }),
        ]}
      />,
    );

    const card = screen.getByTestId("turn-error-card");
    expect(card.textContent).toContain(
      "The provider did not report a specific reason.",
    );
  });

  it("does not render an error card for auth_required failures", () => {
    render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "failed",
            error_code: "auth_required",
            error_message: "Sign in to the provider first.",
          }),
        ]}
      />,
    );

    expect(screen.queryByTestId("turn-error-card")).toBeNull();
  });

  it("does not render an error card for non-failed turns", () => {
    render(
      <VirtualTimeline
        turns={[
          makeTurn({
            status: "completed",
            error_code: "provider_error",
            error_message: "Should stay hidden.",
          }),
        ]}
      />,
    );

    expect(screen.queryByTestId("turn-error-card")).toBeNull();
  });

  it("retries by handing the failed turn back with its original user message", async () => {
    const user = userEvent.setup();
    const onRetryTurn = vi.fn();
    const failed = makeTurn({
      turn_id: "turn-failed",
      user_message: {
        text: "Original prompt that failed",
        attachments: ["att-1"],
      },
    });

    render(<VirtualTimeline turns={[failed]} onRetryTurn={onRetryTurn} />);

    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRetryTurn).toHaveBeenCalledTimes(1);
    const retried = onRetryTurn.mock.calls[0]?.[0] as Turn;
    expect(retried.turn_id).toBe("turn-failed");
    expect(retried.user_message.text).toBe("Original prompt that failed");
    expect(retried.user_message.attachments).toEqual(["att-1"]);
  });

  it("hides the retry action when no retry handler is supplied", () => {
    render(<VirtualTimeline turns={[makeTurn()]} />);

    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });
});
