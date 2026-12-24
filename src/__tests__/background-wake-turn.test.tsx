import type { Turn } from "@braid/protocol-ts";
import { render } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { VirtualTimeline } from "@/features/thread/VirtualTimeline";

function makeTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-wake",
    thread_id: "thread-1",
    ordinal: 2,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "opencode",
    model: "model-a",
    reasoning_effort: null,
    user_message: {
      text: "Background task completed. Continuing automatically.",
      attachments: [],
    },
    origin: "background_wake",
    wake_of_turn_id: "turn-source",
    usage: null,
    error_code: null,
    error_message: null,
    wait: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_012_000,
    assistant_message: "wake answer",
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

describe("background wake turn", () => {
  it("renders an implicit continuation without a prompt or wake notice", () => {
    const { container } = render(<VirtualTimeline turns={[makeTurn()]} />);
    expect(container.querySelector('[data-background-wake="true"]')).toBeNull();
    expect(
      container.querySelector('[data-prompt-turn-id="turn-wake"]'),
    ).toBeNull();
    expect(container.textContent).toContain("wake answer");
    expect(container.textContent).not.toContain(
      "Background task completed. Continuing automatically.",
    );
    expect(container.textContent).not.toContain(
      "Background task completed · continued automatically",
    );
  });

  it("renders a system notice for a host-directed service failure wake", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[
          makeTurn({
            origin: "directed_wake",
            user_message: {
              text: "Background service failed: Service · dev. Continuing automatically.",
              attachments: [],
            },
          }),
        ]}
      />,
    );
    const notice = container.querySelector('[data-directed-wake="true"]');
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain(
      "Background service failed · continued automatically",
    );
    expect(container.querySelector('[data-background-wake="true"]')).toBeNull();
    expect(
      container.querySelector('[data-prompt-turn-id="turn-wake"]')?.textContent,
    ).not.toContain("Background service failed: Service · dev.");
  });

  it("keeps an ordinary user turn as a user bubble", () => {
    const { container } = render(
      <VirtualTimeline
        turns={[makeTurn({ origin: "user", wake_of_turn_id: null })]}
      />,
    );
    expect(container.querySelector('[data-background-wake="true"]')).toBeNull();
    expect(container.textContent).toContain(
      "Background task completed. Continuing automatically.",
    );
  });
});
