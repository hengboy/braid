import type { Thread, Turn } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Composer } from "../features/thread/Composer";
import {
  ComposerFrostLayer,
  ComposerSeasonalEffect,
} from "../features/thread/ComposerSeasonalEffect";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { ThemeProvider, useTheme } from "../lib/theme";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  project,
  renderApp,
} from "./support/app-flow-harness";

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

function threadFixture(): Thread {
  return {
    thread_id: "thread-snow",
    project_id: "proj-snow",
    workspace_id: "ws-snow",
    title: "Seasonal effect",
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
  };
}

function queuedTurnFixture(): Turn {
  return {
    turn_id: "turn-queued",
    thread_id: "thread-snow",
    ordinal: 1,
    status: "queued",
    queue_position: 1,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: null,
    user_message: { text: "queued message", attachments: [] },
    tool_calls: [],
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: 1,
    finished_at: 2,
  };
}

/** Minimal wrapper: the stage finds the sibling form the way the composer has it. */
function ComposerHarness({
  enabled,
  onDisable,
}: {
  enabled?: boolean;
  onDisable?: () => void;
}): ReactElement {
  return (
    <div className="composer-seasonal relative w-[720px]">
      <ComposerSeasonalEffect enabled={enabled} onDisable={onDisable} />
      <form aria-label="Composer">
        <ComposerFrostLayer enabled={enabled} />
        <p>Body</p>
      </form>
    </div>
  );
}

function stubReducedMotion(matches: boolean): void {
  vi.spyOn(window, "matchMedia").mockImplementation(
    (query: string) =>
      ({
        matches: query === REDUCED_MOTION_QUERY ? matches : false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(() => false),
      }) as unknown as MediaQueryList,
  );
}

function ThemeProbe(): ReactElement {
  const { resolved, setPreference } = useTheme();
  return (
    <div>
      <span data-testid="resolved-theme">{resolved}</span>
      <button type="button" onClick={() => setPreference("light")}>
        Use light
      </button>
    </div>
  );
}

beforeEach(() => {
  window.localStorage.clear();
  delete document.documentElement.dataset.theme;
});

afterEach(() => {
  window.localStorage.clear();
  delete document.documentElement.dataset.theme;
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("composer seasonal effect", () => {
  it("renders snowfall, snow cap and frost by default with the dismissal control", () => {
    render(<ComposerHarness onDisable={vi.fn()} />);

    expect(
      document.querySelector("[data-composer-seasonal-stage]"),
    ).not.toBeNull();
    expect(
      document.querySelector("[data-composer-seasonal-cap]"),
    ).not.toBeNull();
    expect(document.querySelector("[data-composer-frost]")).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Hide Seasonal Effects" }),
    ).toBeInTheDocument();
  });

  it("paints every decorative layer below the composer column content", () => {
    render(<ComposerHarness onDisable={vi.fn()} />);

    const stage = document.querySelector<HTMLElement>(
      "[data-composer-seasonal-stage]",
    );
    const cap = document.querySelector<HTMLElement>(
      "[data-composer-seasonal-cap]",
    );
    const dismiss = document.querySelector<HTMLElement>(
      "[data-composer-seasonal-dismiss]",
    );
    expect(stage?.className).toContain("z-[-10]");
    expect(cap?.className).toContain("z-[-10]");
    expect(dismiss?.className).toContain("z-[-1]");
  });

  it("reports a dismissal through the corner control", () => {
    const onDisable = vi.fn();
    render(<ComposerHarness onDisable={onDisable} />);

    fireEvent.click(
      screen.getByRole("button", { name: "Hide Seasonal Effects" }),
    );

    expect(onDisable).toHaveBeenCalledTimes(1);
  });

  it("reveals the dismissal only when the pointer reaches the top-right corner", () => {
    render(<ComposerHarness onDisable={vi.fn()} />);
    const form = screen.getByRole("form", { name: "Composer" });
    form.getBoundingClientRect = () =>
      ({
        left: 40,
        top: 100,
        right: 760,
        bottom: 220,
        width: 720,
        height: 120,
        x: 40,
        y: 100,
        toJSON: () => ({}),
      }) as DOMRect;
    const dismiss = document.querySelector("[data-composer-seasonal-dismiss]");

    expect(dismiss).not.toHaveAttribute("data-revealed", "true");
    fireEvent.pointerMove(document, { clientX: 200, clientY: 150 });
    expect(dismiss).not.toHaveAttribute("data-revealed", "true");

    fireEvent.pointerMove(document, { clientX: 700, clientY: 110 });
    expect(dismiss).toHaveAttribute("data-revealed", "true");

    fireEvent.pointerMove(document, { clientX: 700, clientY: 200 });
    expect(dismiss).not.toHaveAttribute("data-revealed", "true");

    fireEvent.pointerMove(document, { clientX: 700, clientY: 110 });
    expect(dismiss).toHaveAttribute("data-revealed", "true");
    fireEvent.pointerLeave(document.documentElement);
    expect(dismiss).not.toHaveAttribute("data-revealed", "true");
  });

  it("renders compositor-driven snowflakes without a JavaScript frame loop", () => {
    const requestFrame = vi.spyOn(window, "requestAnimationFrame");
    render(<ComposerHarness />);

    const stage = document.querySelector("[data-composer-seasonal-stage]");
    expect(stage).not.toBeNull();
    expect(stage?.querySelector("canvas")).toBeNull();
    const flakes = stage?.querySelectorAll("[data-snowflake]") ?? [];
    expect(flakes).toHaveLength(28);
    for (const flake of flakes) {
      expect(flake).toHaveClass("braid-snow-flake");
      expect(flake.querySelector(".braid-snow-sway")).not.toBeNull();
    }
    expect(flakes[0]?.getAttribute("style")).toContain("--snow-fall-duration");
    expect(requestFrame).not.toHaveBeenCalled();
  });

  it("unmounts every layer after the fade-out without a frame loop", () => {
    vi.useFakeTimers();
    const requestFrame = vi.spyOn(window, "requestAnimationFrame");
    const { rerender } = render(<ComposerHarness enabled />);

    expect(requestFrame).not.toHaveBeenCalled();

    rerender(<ComposerHarness enabled={false} />);
    // The fade-out keeps the decoration mounted for its duration.
    expect(
      document.querySelector("[data-composer-seasonal-stage]"),
    ).not.toBeNull();

    act(() => {
      vi.advanceTimersByTime(320);
    });

    expect(document.querySelector("[data-composer-seasonal-stage]")).toBeNull();
    expect(document.querySelector("[data-composer-seasonal-cap]")).toBeNull();
    expect(document.querySelector("[data-composer-frost]")).toBeNull();
  });

  it("stops the snowfall under prefers-reduced-motion while keeping the static layers", () => {
    stubReducedMotion(true);
    const requestFrame = vi.spyOn(window, "requestAnimationFrame");
    render(<ComposerHarness />);

    expect(requestFrame).not.toHaveBeenCalled();
    expect(
      document.querySelector("[data-composer-seasonal-stage]"),
    ).toHaveAttribute("data-reduced-motion", "true");
    expect(
      document.querySelector("[data-composer-seasonal-cap]"),
    ).not.toBeNull();
    expect(document.querySelector("[data-composer-frost]")).not.toBeNull();
  });

  it("pauses on a hidden document and resumes when it returns", () => {
    render(<ComposerHarness />);
    const stage = document.querySelector("[data-composer-seasonal-stage]");
    expect(stage).not.toHaveAttribute("data-paused");

    const visibility = { hidden: true };
    Object.defineProperty(document, "hidden", {
      configurable: true,
      get: () => visibility.hidden,
    });
    try {
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(stage).toHaveAttribute("data-paused", "true");

      visibility.hidden = false;
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(stage).not.toHaveAttribute("data-paused");
    } finally {
      Reflect.deleteProperty(document, "hidden");
    }
  });

  it("pauses when Electron reports the window hidden through the visibility bridge", () => {
    render(<ComposerHarness />);
    const stage = document.querySelector("[data-composer-seasonal-stage]");
    expect(stage).not.toHaveAttribute("data-paused");

    act(() => {
      document.documentElement.dataset.windowVisible = "false";
      window.dispatchEvent(new Event("braid:window-visibility"));
    });
    expect(stage).toHaveAttribute("data-paused", "true");

    act(() => {
      delete document.documentElement.dataset.windowVisible;
      window.dispatchEvent(new Event("braid:window-visibility"));
    });
    expect(stage).not.toHaveAttribute("data-paused");
  });

  it("switches the painted palette with the resolved theme", () => {
    window.localStorage.setItem("braid.theme", "dark");
    render(
      <ThemeProvider>
        <ComposerHarness />
        <ThemeProbe />
      </ThemeProvider>,
    );

    const stage = document.querySelector("[data-composer-seasonal-stage]");
    const frost = document.querySelector("[data-composer-frost]");
    expect(stage?.getAttribute("data-composer-seasonal-stage")).toBe("dark");
    expect(frost?.getAttribute("data-composer-frost")).toBe("dark");

    fireEvent.click(screen.getByRole("button", { name: "Use light" }));

    expect(screen.getByTestId("resolved-theme")).toHaveTextContent("light");
    expect(
      document
        .querySelector("[data-composer-seasonal-stage]")
        ?.getAttribute("data-composer-seasonal-stage"),
    ).toBe("light");
    expect(
      document
        .querySelector("[data-composer-frost]")
        ?.getAttribute("data-composer-frost"),
    ).toBe("light");
  });
});

describe("composer seasonal effect integration", () => {
  it("keeps the composer form free of overflow clipping while the frost clips itself", () => {
    render(
      <Composer
        thread={threadFixture()}
        descriptor={makeHostDescriptor({ host_id: "local-host" })}
        running={false}
        onSubmit={vi.fn()}
      />,
    );

    const field = screen.getByRole("textbox", { name: "Message" });
    const form = field.closest("form");
    expect(form).not.toBeNull();
    if (!form) {
      return;
    }
    expect(form.className).not.toMatch(/overflow-(hidden|clip)/);
    expect(form.className).not.toContain("backdrop-blur");
    const frost = form.querySelector("[data-composer-frost]");
    expect(frost).not.toBeNull();
    expect(frost?.className).toContain("overflow-hidden");
    expect(frost?.className).toContain("rounded-[inherit]");
  });

  it("keeps the dismissal hidden when the message input is focused", () => {
    render(
      <Composer
        thread={threadFixture()}
        descriptor={makeHostDescriptor({ host_id: "local-host" })}
        running={false}
        onSubmit={vi.fn()}
        onDisableSeasonalEffects={vi.fn()}
      />,
    );

    const field = screen.getByRole("textbox", { name: "Message" });
    act(() => {
      field.focus();
    });

    expect(field).toHaveFocus();
    expect(
      document.querySelector("[data-composer-seasonal-dismiss]"),
    ).not.toHaveAttribute("data-revealed", "true");
  });

  it("mounts no seasonal layer when the preference is off", () => {
    render(
      <Composer
        thread={threadFixture()}
        descriptor={makeHostDescriptor({ host_id: "local-host" })}
        running={false}
        onSubmit={vi.fn()}
        seasonalEffects={false}
      />,
    );

    expect(document.querySelector("[data-composer-seasonal-stage]")).toBeNull();
    expect(document.querySelector("[data-composer-frost]")).toBeNull();
  });

  it("persists the Settings appearance switch and unmounts the composer effect", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, makeHostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const settings = await screen.findByRole("dialog", { name: "Settings" });

    const toggle = within(settings).getByRole("button", {
      name: "Seasonal Effects",
    });
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    expect(
      document.querySelector("[data-composer-seasonal-stage]"),
    ).not.toBeNull();

    await user.click(toggle);

    expect(toggle).toHaveAttribute("aria-pressed", "false");
    const stored = JSON.parse(
      window.localStorage.getItem("braid.preferences") ?? "{}",
    ) as { appearance?: { seasonalEffects?: boolean } };
    expect(stored.appearance?.seasonalEffects).toBe(false);
    await waitFor(() =>
      expect(
        document.querySelector("[data-composer-seasonal-stage]"),
      ).toBeNull(),
    );

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-pressed", "true");
    await waitFor(() =>
      expect(
        document.querySelector("[data-composer-seasonal-stage]"),
      ).not.toBeNull(),
    );
    const restored = JSON.parse(
      window.localStorage.getItem("braid.preferences") ?? "{}",
    ) as { appearance?: { seasonalEffects?: boolean } };
    expect(restored.appearance?.seasonalEffects).toBe(true);
  });

  it("isolates the composer column and withholds the dismissal above a visible queue", () => {
    render(
      <ThreadWorkspace
        thread={{ ...threadFixture(), queue_held: true, queued_count: 1 }}
        turns={[]}
        queuedTurns={[queuedTurnFixture()]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={() => undefined}
        onGetBlob={async () => new Blob()}
        reviewOpen={false}
        onToggleReview={() => undefined}
        seasonalEffects
        onDisableSeasonalEffects={vi.fn()}
      />,
    );

    expect(screen.getByLabelText("Queued turns")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Hide Seasonal Effects" }),
    ).toBeNull();
    const field = screen.getByRole("textbox", { name: "Message" });
    const wrapper = field.closest("form")?.closest("div.isolate");
    expect(wrapper).not.toBeNull();
    // The snow cap reaches above the card, so the enabled effect widens the
    // gap in front of the composer instead of sitting on the conversation.
    expect(wrapper?.className).toContain("pt-6");
  });
});
