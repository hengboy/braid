import type {
  BrowserSessionStream,
  ScreencastFrame,
} from "@braid/client-runtime";
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  BrowserCanvas,
  computeCanvasLayout,
  resolveStableTargetViewport,
} from "../features/browser/BrowserCanvas";

type FakeBitmap = {
  width: number;
  height: number;
  close: ReturnType<typeof vi.fn>;
};

function makeFrame(
  width: number,
  height: number,
  dpr: number,
  seq: number,
): ScreencastFrame {
  return {
    header: {
      version: 1,
      flags: 1,
      seq,
      width,
      height,
      dprX100: Math.round(dpr * 100),
      format: 1,
      payloadLen: 1,
    },
    seq,
    width,
    height,
    dpr,
    keyframe: true,
    format: "jpeg",
    mime: "image/jpeg",
    payload: new Uint8Array([0xff]),
  };
}

function fakeStream() {
  let onFrame: ((frame: ScreencastFrame) => void) | null = null;
  const stream = {
    sessionId: "session-1",
    subscribe: vi.fn(
      (handlers: { onFrame?: (frame: ScreencastFrame) => void }) => {
        onFrame = handlers.onFrame ?? null;
        return () => {};
      },
    ),
    resize: vi.fn(),
    startScreencast: vi.fn(),
  };
  return {
    stream,
    sendFrame(frame: ScreencastFrame) {
      if (!onFrame) {
        throw new Error("BrowserCanvas did not subscribe to the stream");
      }
      onFrame(frame);
    },
  };
}

function mockContainerRect(width: number, height: number) {
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
    width,
    height,
    top: 0,
    left: 0,
    right: width,
    bottom: height,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect);
}

function mockDevicePixelRatio(dpr: number) {
  Object.defineProperty(window, "devicePixelRatio", {
    configurable: true,
    value: dpr,
  });
}

function makeBitmap(width: number, height: number): FakeBitmap {
  return { width, height, close: vi.fn() };
}

function installCanvasSurface() {
  const drawImage = vi.fn();
  const ctx = {
    canvas: null,
    clearRect: vi.fn(),
    drawImage,
    setTransform: vi.fn(),
    imageSmoothingEnabled: false,
    imageSmoothingQuality: "low",
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(((
    kind: string,
  ) => (kind === "2d" ? ctx : null)) as HTMLCanvasElement["getContext"]);
  return { ctx, drawImage };
}

function installBitmapQueue() {
  const queue: FakeBitmap[] = [];
  const createImageBitmapMock = vi.fn(async () => {
    const bitmap = queue.shift();
    if (!bitmap) {
      throw new Error("no bitmap queued");
    }
    return bitmap as unknown as ImageBitmap;
  });
  vi.stubGlobal("createImageBitmap", createImageBitmapMock);
  return { queue, createImageBitmapMock };
}

function getCanvas(): HTMLCanvasElement {
  const canvas = document.querySelector<HTMLCanvasElement>(
    'canvas[aria-label="Browser viewport"]',
  );
  if (!canvas) {
    throw new Error("canvas not rendered");
  }
  return canvas;
}

async function flushFrame(
  harness: ReturnType<typeof fakeStream>,
  queue: FakeBitmap[],
  bitmap: FakeBitmap,
  frame: ScreencastFrame,
) {
  queue.push(bitmap);
  await act(async () => {
    harness.sendFrame(frame);
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

const originalDevicePixelRatio = Object.getOwnPropertyDescriptor(
  window,
  "devicePixelRatio",
);

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    callback(0);
    return 1;
  });
  vi.stubGlobal("cancelAnimationFrame", () => {});
});

afterEach(() => {
  vi.unstubAllGlobals();
  if (originalDevicePixelRatio) {
    Object.defineProperty(window, "devicePixelRatio", originalDevicePixelRatio);
  }
});

const baseProps = (stream: ReturnType<typeof fakeStream>["stream"]) => ({
  stream: stream as unknown as BrowserSessionStream,
  live: true,
  visible: true,
  controlMode: "idle" as const,
  onOpenNativeWindow: () => {},
  onReturnControl: () => {},
});

describe("BrowserCanvas frame stability", () => {
  it("keeps canvas geometry and reported viewport stable across 1600/1599/533x400 frames", async () => {
    mockDevicePixelRatio(2);
    mockContainerRect(800, 500);
    installCanvasSurface();
    const { queue } = installBitmapQueue();
    const harness = fakeStream();
    const onViewportSizeChange = vi.fn();

    render(
      <BrowserCanvas
        {...baseProps(harness.stream)}
        onViewportSizeChange={onViewportSizeChange}
      />,
    );

    const canvas = getCanvas();

    const firstBitmap = makeBitmap(1600, 1000);
    await flushFrame(harness, queue, firstBitmap, makeFrame(1600, 1000, 2, 1));
    expect(canvas.width).toBe(1600);
    expect(canvas.height).toBe(1000);
    expect(canvas.style.left).toBe("0px");
    expect(canvas.style.top).toBe("0px");
    expect(canvas.style.width).toBe("800px");
    expect(canvas.style.height).toBe("500px");

    const secondBitmap = makeBitmap(1599, 1000);
    await flushFrame(harness, queue, secondBitmap, makeFrame(1599, 1000, 2, 2));
    expect(canvas.width).toBe(1600);
    expect(canvas.height).toBe(1000);
    expect(canvas.style.left).toBe("0px");
    expect(canvas.style.top).toBe("0px");
    expect(canvas.style.width).toBe("800px");
    expect(canvas.style.height).toBe("500px");

    const outlierBitmap = makeBitmap(533, 400);
    await flushFrame(harness, queue, outlierBitmap, makeFrame(533, 400, 1, 3));
    expect(canvas.width).toBe(1600);
    expect(canvas.height).toBe(1000);
    expect(canvas.style.left).toBe("0px");
    expect(canvas.style.top).toBe("0px");
    expect(canvas.style.width).toBe("800px");
    expect(canvas.style.height).toBe("500px");

    expect(onViewportSizeChange.mock.calls).toEqual([
      [800, 500],
      [800, 500],
      [800, 500],
    ]);
    expect(onViewportSizeChange).not.toHaveBeenCalledWith(533, 400);
  });

  it("keeps emulated viewport scaling stable and reports the emulated size", async () => {
    mockDevicePixelRatio(2);
    mockContainerRect(800, 600);
    const { drawImage } = installCanvasSurface();
    const { queue } = installBitmapQueue();
    const harness = fakeStream();
    const onViewportSizeChange = vi.fn();

    render(
      <BrowserCanvas
        {...baseProps(harness.stream)}
        emulatedViewport={{ width: 1280, height: 720 }}
        onViewportSizeChange={onViewportSizeChange}
      />,
    );
    onViewportSizeChange.mockClear();

    const canvas = getCanvas();

    const firstBitmap = makeBitmap(1600, 900);
    await flushFrame(harness, queue, firstBitmap, makeFrame(1600, 900, 2, 1));
    expect(canvas.width).toBe(1600);
    expect(canvas.height).toBe(900);
    expect(canvas.style.left).toBe("0px");
    expect(canvas.style.top).toBe("75px");
    expect(canvas.style.width).toBe("800px");
    expect(canvas.style.height).toBe("450px");

    const secondBitmap = makeBitmap(1599, 900);
    await flushFrame(harness, queue, secondBitmap, makeFrame(1599, 900, 2, 2));
    expect(canvas.width).toBe(1600);
    expect(canvas.height).toBe(900);
    expect(canvas.style.left).toBe("0px");
    expect(canvas.style.top).toBe("75px");
    expect(canvas.style.width).toBe("800px");
    expect(canvas.style.height).toBe("450px");
    expect(drawImage).toHaveBeenLastCalledWith(secondBitmap, 0, 0, 1600, 900);

    expect(onViewportSizeChange.mock.calls).toEqual([
      [1280, 720],
      [1280, 720],
    ]);
  });
});

describe("resolveStableTargetViewport", () => {
  it("prefers the emulated preset over the synced container size", () => {
    expect(
      resolveStableTargetViewport({
        emulatedViewport: { width: 1280, height: 720 },
        viewportCssWidth: 800,
        viewportCssHeight: 500,
      }),
    ).toEqual({ width: 1280, height: 720 });
  });

  it("falls back to the synced container size, then null before initialization", () => {
    expect(
      resolveStableTargetViewport({
        emulatedViewport: null,
        viewportCssWidth: 800,
        viewportCssHeight: 500,
      }),
    ).toEqual({ width: 800, height: 500 });
    expect(
      resolveStableTargetViewport({
        emulatedViewport: null,
        viewportCssWidth: 0,
        viewportCssHeight: 0,
      }),
    ).toBeNull();
  });
});

describe("computeCanvasLayout", () => {
  const base = {
    frameDpr: 2,
    devicePixelRatio: 2,
    containerLeft: 0,
    containerTop: 0,
    containerWidth: 800,
    containerHeight: 500,
    fitWidth: false,
    emulatedViewport: null,
    targetViewport: { width: 800, height: 500 },
  };

  it("ignores 1px bitmap width differences in normal mode", () => {
    const wide = computeCanvasLayout({
      ...base,
      bitmapWidth: 1600,
      bitmapHeight: 1000,
    });
    const narrow = computeCanvasLayout({
      ...base,
      bitmapWidth: 1599,
      bitmapHeight: 1000,
    });
    expect(narrow).toEqual(wide);
    expect(wide).toMatchObject({
      offsetX: 0,
      offsetY: 0,
      width: 800,
      height: 500,
      backingWidth: 1600,
      backingHeight: 1000,
    });
  });

  it("derives fitWidth height from the stable target aspect ratio", () => {
    const wide = computeCanvasLayout({
      ...base,
      containerHeight: 600,
      fitWidth: true,
      bitmapWidth: 1600,
      bitmapHeight: 1000,
    });
    const narrow = computeCanvasLayout({
      ...base,
      containerHeight: 600,
      fitWidth: true,
      bitmapWidth: 1599,
      bitmapHeight: 1000,
    });
    expect(narrow).toEqual(wide);
    expect(wide).toMatchObject({
      offsetX: 0,
      offsetY: 50,
      width: 800,
      height: 500,
      backingWidth: 1600,
      backingHeight: 1000,
    });
  });

  it("derives emulated scaling from the emulated viewport, not the bitmap", () => {
    const wide = computeCanvasLayout({
      ...base,
      containerHeight: 600,
      emulatedViewport: { width: 1280, height: 720 },
      targetViewport: { width: 1280, height: 720 },
      bitmapWidth: 2560,
      bitmapHeight: 1440,
    });
    const narrow = computeCanvasLayout({
      ...base,
      containerHeight: 600,
      emulatedViewport: { width: 1280, height: 720 },
      targetViewport: { width: 1280, height: 720 },
      bitmapWidth: 2559,
      bitmapHeight: 1440,
    });
    expect(narrow).toEqual(wide);
    expect(wide).toMatchObject({
      offsetX: 0,
      offsetY: 75,
      width: 800,
      height: 450,
      backingWidth: 1600,
      backingHeight: 900,
    });
  });
});
