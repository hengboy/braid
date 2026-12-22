import { act, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../lib/i18n";

type Posted = Record<string, unknown>;

class ControlledWorker {
  static instances: ControlledWorker[] = [];
  onmessage: ((event: MessageEvent) => void) | null = null;
  onerror: ((event: ErrorEvent) => void) | null = null;
  posted: Posted[] = [];
  constructor() {
    ControlledWorker.instances.push(this);
  }
  postMessage(message: Posted): void {
    this.posted.push(message);
  }
  terminate(): void {}
  addEventListener(): void {}
  removeEventListener(): void {}
}

describe("CodeBlock highlighting", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("keeps the English unlabelled fence label and localizes it in Chinese", async () => {
    const { CodeBlock } = await import("../components/agentic/code-block");
    const english = render(<CodeBlock code={"echo hi\n"} />);
    expect(english.container.textContent).toContain("code");
    const chinese = render(
      <I18nProvider language="zh">
        <CodeBlock code={"echo hi\n"} />
      </I18nProvider>,
    );
    expect(chinese.container.textContent).toContain("代码");
    expect(chinese.container.textContent).not.toContain("code");
  });

  it("debounces requests by 150ms and keeps previous tokens visible until the new answer arrives", async () => {
    vi.resetModules();
    vi.useFakeTimers();
    vi.stubGlobal("Worker", ControlledWorker);
    const { CodeBlock } = await import("../components/agentic/code-block");
    const { container, rerender } = render(
      <CodeBlock code={"const a = 1;\n"} language="ts" />,
    );
    expect(ControlledWorker.instances).toHaveLength(0);
    act(() => {
      vi.advanceTimersByTime(150);
    });
    const worker = ControlledWorker.instances[0];
    expect(worker).toBeDefined();
    const firstRequest = worker?.posted.at(-1);
    expect(firstRequest).toMatchObject({ language: "typescript" });
    expect(typeof firstRequest?.id).toBe("number");
    await act(async () => {
      worker?.onmessage?.({
        data: {
          id: firstRequest?.id,
          lines: [[{ content: "const a = 1;", color: "#123456" }]],
        },
      } as MessageEvent);
      await Promise.resolve();
    });
    const highlighted = () =>
      container.querySelector<HTMLElement>("pre code > span > span");
    expect(highlighted()?.textContent).toBe("const a = 1;");

    // A streaming source update clears neither the rendered tokens nor the
    // previous highlight while the debounced next request is in flight.
    rerender(<CodeBlock code={"const a = 1;\nconst b = 2;\n"} language="ts" />);
    expect(highlighted()?.textContent).toBe("const a = 1;");
    act(() => {
      vi.advanceTimersByTime(149);
    });
    expect(worker?.posted.at(-1)?.id).toBe(firstRequest?.id);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    const secondRequest = worker?.posted.at(-1);
    expect(secondRequest?.id).not.toBe(firstRequest?.id);
    expect(highlighted()?.textContent).toBe("const a = 1;");
  });

  it("renders one block row per source line before and after tokens arrive", async () => {
    vi.resetModules();
    vi.useFakeTimers();
    vi.stubGlobal("Worker", ControlledWorker);
    ControlledWorker.instances.length = 0;
    const { CodeBlock } = await import("../components/agentic/code-block");
    const { container } = render(
      <CodeBlock code={"first line\n\nthird line\n"} language="ts" />,
    );
    const pre = container.querySelector("pre");
    expect(pre).toHaveClass("overscroll-x-contain");
    expect(pre).not.toHaveClass("overscroll-y-none");
    const rowTexts = () =>
      [...container.querySelectorAll("pre code > span.block")].map(
        (row) => row.textContent,
      );
    expect(rowTexts()).toEqual(["first line", "\n", "third line"]);
    expect(container.querySelectorAll("pre code > span.block")).toHaveLength(3);
    const plainMarkup = container.querySelector("pre code")?.innerHTML;

    act(() => {
      vi.advanceTimersByTime(150);
    });
    const worker = ControlledWorker.instances[0];
    const request = worker?.posted.at(-1);
    await act(async () => {
      worker?.onmessage?.({
        data: {
          id: request?.id,
          lines: [
            [{ content: "first line", color: "#123456" }],
            [{ content: "" }],
            [{ content: "third line", color: "#123456" }],
          ],
        },
      } as MessageEvent);
      await Promise.resolve();
    });

    expect(rowTexts()).toEqual(["first line", "\n", "third line"]);
    const rows = [
      ...container.querySelectorAll<HTMLElement>("pre code > span.block"),
    ];
    expect(rows).toHaveLength(3);
    expect(rows[1]?.textContent).toBe("\n");
    expect(rows[1]?.querySelector("span")).toBeNull();
    expect(container.querySelector("pre code > span > span")?.textContent).toBe(
      "first line",
    );
    expect(container.querySelector("pre code")?.innerHTML).not.toBe(
      plainMarkup,
    );
  });

  it("reuses highlighted tokens across remounts without a new worker request", async () => {
    vi.resetModules();
    vi.useFakeTimers();
    vi.stubGlobal("Worker", ControlledWorker);
    ControlledWorker.instances.length = 0;
    const { CodeBlock } = await import("../components/agentic/code-block");
    const first = render(<CodeBlock code={"const a = 1;\n"} language="ts" />);
    act(() => {
      vi.advanceTimersByTime(150);
    });
    const worker = ControlledWorker.instances[0];
    const request = worker?.posted.at(-1);
    expect(worker?.posted).toHaveLength(1);
    await act(async () => {
      worker?.onmessage?.({
        data: {
          id: request?.id,
          lines: [[{ content: "const a = 1;", color: "#123456" }]],
        },
      } as MessageEvent);
      await Promise.resolve();
    });
    expect(
      first.container.querySelector("pre code > span > span")?.textContent,
    ).toBe("const a = 1;");
    first.unmount();

    const second = render(<CodeBlock code={"const a = 1;\n"} language="ts" />);
    expect(
      second.container.querySelector("pre code > span > span")?.textContent,
    ).toBe("const a = 1;");
    expect(worker?.posted).toHaveLength(1);
  });

  it("renders no rows for an empty source", async () => {
    const { CodeBlock } = await import("../components/agentic/code-block");
    const { container } = render(<CodeBlock code={""} />);
    expect(container.querySelectorAll("pre code > span.block")).toHaveLength(0);
  });

  it("keeps oversized code blocks plain instead of tokenizing every line", async () => {
    vi.resetModules();
    vi.useFakeTimers();
    vi.stubGlobal("Worker", ControlledWorker);
    ControlledWorker.instances.length = 0;
    const { CodeBlock } = await import("../components/agentic/code-block");
    const code = Array.from(
      { length: 200 },
      (_, index) => `const value${index} = ${index};`,
    ).join("\n");
    const { container } = render(
      <CodeBlock code={`${code}\n`} language="ts" />,
    );
    expect(container.querySelectorAll("pre code > span.block")).toHaveLength(
      200,
    );
    act(() => {
      vi.advanceTimersByTime(1_000);
    });
    expect(ControlledWorker.instances).toHaveLength(0);
    expect(container.querySelector("pre code > span > span")).toBeNull();
  });
});
