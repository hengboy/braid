import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach, vi } from "vitest";

/**
 * jsdom lacks the observing primitives the workbench relies on. The stubs
 * below keep xterm, shiki and the virtualizer able to mount, while WebGL and
 * module workers deliberately degrade to their documented fallbacks.
 */
type ObserverEntry = { target: Element; contentRect: DOMRectReadOnly };

class ResizeObserverStub implements ResizeObserver {
  static instances: ResizeObserverStub[] = [];
  readonly targets = new Set<Element>();
  constructor(private readonly callback: ResizeObserverCallback) {
    ResizeObserverStub.instances.push(this);
  }
  observe(target: Element): void {
    this.targets.add(target);
  }
  unobserve(target: Element): void {
    this.targets.delete(target);
  }
  disconnect(): void {
    this.targets.clear();
  }
  /** Test seam: deliver one synthetic observation to every watched element. */
  trigger(): void {
    const entries = Array.from(this.targets, (target) => ({
      target,
      contentRect: {
        width: 800,
        height: 600,
        top: 0,
        left: 0,
        bottom: 600,
        right: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      } as DOMRectReadOnly,
    })) as ObserverEntry[];
    this.callback(entries as ResizeObserverEntry[], this);
  }
}

class WorkerStub {
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: ErrorEvent) => void) | null = null;
  postMessage(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
  terminate(): void {}
}

vi.stubGlobal("ResizeObserver", ResizeObserverStub);
vi.stubGlobal("Worker", WorkerStub);
(globalThis as unknown as Record<string, unknown>).__braidResizeObservers =
  ResizeObserverStub.instances;

if (!window.matchMedia) {
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    configurable: true,
    value: (query: string): MediaQueryList =>
      ({
        matches: false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(() => false),
      }) as unknown as MediaQueryList,
  });
}

const noop = () => {};
const context2d = {
  canvas: null as HTMLCanvasElement | null,
  fillStyle: "#000",
  strokeStyle: "#000",
  font: "10px sans-serif",
  globalAlpha: 1,
  lineWidth: 1,
  textBaseline: "alphabetic",
  clearRect: noop,
  fillRect: noop,
  strokeRect: noop,
  fillText: noop,
  strokeText: noop,
  measureText: (text: string) => ({ width: text.length * 8 }),
  drawImage: noop,
  save: noop,
  restore: noop,
  translate: noop,
  scale: noop,
  rotate: noop,
  setTransform: noop,
  beginPath: noop,
  closePath: noop,
  moveTo: noop,
  lineTo: noop,
  arc: noop,
  quadraticCurveTo: noop,
  clip: noop,
  stroke: noop,
  fill: noop,
  rect: noop,
  createLinearGradient: () => ({ addColorStop: noop }),
  createRadialGradient: () => ({ addColorStop: noop }),
  getImageData: (_x: number, _y: number, width: number, height: number) => ({
    data: new Uint8ClampedArray(width * height * 4),
    width,
    height,
  }),
  putImageData: noop,
};

Object.defineProperty(HTMLCanvasElement.prototype, "getContext", {
  writable: true,
  configurable: true,
  value: (kind: string) => {
    if (kind === "2d") return { ...context2d };
    // No WebGL in jsdom: xterm must take its canvas/DOM fallback path.
    return null;
  },
});

URL.createObjectURL = vi.fn(() => "blob:stub-preview");
URL.revokeObjectURL = vi.fn();

afterEach(() => {
  cleanup();
  ResizeObserverStub.instances.length = 0;
  vi.restoreAllMocks();
});
