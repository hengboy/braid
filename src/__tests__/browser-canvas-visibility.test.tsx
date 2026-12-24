import type { BrowserSessionStream } from "@braid/client-runtime";
import { render } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { BrowserCanvas } from "../features/browser";

function fakeStream() {
  return {
    sessionId: "session-1",
    subscribe: vi.fn(() => () => {}),
    resize: vi.fn(),
    startScreencast: vi.fn(),
  };
}

function canvasProps(stream: ReturnType<typeof fakeStream>, visible: boolean) {
  return {
    stream: stream as unknown as BrowserSessionStream,
    live: true,
    visible,
    controlMode: "idle" as const,
    onOpenNativeWindow: () => {},
    onReturnControl: () => {},
  };
}

describe("BrowserCanvas visibility", () => {
  it("starts the screencast only while visible so hidden tabs cannot steal the foreground target", () => {
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      width: 800,
      height: 600,
      top: 0,
      left: 0,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect);
    const stream = fakeStream();
    const { rerender } = render(
      <BrowserCanvas {...canvasProps(stream, false)} />,
    );
    expect(stream.startScreencast).not.toHaveBeenCalled();
    expect(stream.resize).not.toHaveBeenCalled();

    rerender(<BrowserCanvas {...canvasProps(stream, true)} />);
    expect(stream.resize).toHaveBeenCalledWith(800, 600, 100);
    expect(stream.startScreencast).toHaveBeenCalledWith({
      maxWidth: 800,
      maxHeight: 600,
      maxFps: 30,
      dprX100: 100,
    });
  });
});
