import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useEscapeDismiss } from "@/components/ui/escape-layer";

function Layer({ open, onDismiss }: { open: boolean; onDismiss: () => void }) {
  useEscapeDismiss(open, onDismiss);
  return null;
}

describe("escape layer", () => {
  it("dismisses only the topmost open layer per Escape", async () => {
    const calls: string[] = [];
    const { rerender } = render(
      <>
        <Layer open onDismiss={() => calls.push("sidebar")} />
        <Layer open onDismiss={() => calls.push("review")} />
      </>,
    );

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(calls).toEqual(["review"]));

    rerender(
      <>
        <Layer open onDismiss={() => calls.push("sidebar")} />
        <Layer open={false} onDismiss={() => calls.push("review")} />
      </>,
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(calls).toEqual(["review", "sidebar"]));
  });

  it("leaves every layer open when a modal already consumed the key", async () => {
    const calls: string[] = [];
    let modalDismissals = 0;
    render(
      <>
        <Layer open onDismiss={() => calls.push("sidebar")} />
        <div
          role="dialog"
          aria-modal="true"
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              modalDismissals += 1;
            }
          }}
        >
          <input aria-label="dialog field" />
        </div>
      </>,
    );

    fireEvent.keyDown(screen.getByLabelText("dialog field"), {
      key: "Escape",
    });

    await waitFor(() => expect(modalDismissals).toBe(1));
    expect(calls).toEqual([]);
  });

  it("ignores Escape when no layer is open", async () => {
    const calls: string[] = [];
    render(<Layer open={false} onDismiss={() => calls.push("sidebar")} />);

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(calls).toEqual([]));
  });
});
