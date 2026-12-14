import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  FatalShell,
  reportWorkbenchError,
  WorkbenchErrorBoundary,
} from "../app/ErrorBoundary";

function Boom(): never {
  throw new Error("render exploded");
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WorkbenchErrorBoundary and FatalShell", () => {
  it("catches uncaught render errors, reports them, and exposes reload", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const onError = vi.fn();
    const onReload = vi.fn();

    render(
      <WorkbenchErrorBoundary onError={onError} onReload={onReload}>
        <Boom />
      </WorkbenchErrorBoundary>,
    );

    expect(screen.getByRole("alert")).toBeInTheDocument();
    expect(screen.getByText("render exploded")).toBeInTheDocument();
    expect(onError).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Reload window" }));
    expect(onReload).toHaveBeenCalledTimes(1);
  });

  it("forwards bounded error reports through platform.logWebview without throwing", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const logWebview = vi.fn().mockRejectedValue(new Error("ipc offline"));

    reportWorkbenchError(
      { logWebview },
      "react.render",
      new Error("broken tree"),
      "at SubagentPanel",
    );

    expect(logWebview).toHaveBeenCalledWith(
      "error",
      "react.render: broken tree",
      expect.stringContaining("at SubagentPanel"),
    );
  });

  it("renders FatalShell reload action directly", () => {
    const onReload = vi.fn();
    render(
      <FatalShell
        title="Braid failed to start"
        message="host unreachable"
        detail="stack line 1"
        onReload={onReload}
      />,
    );

    expect(screen.getByText("Braid failed to start")).toBeInTheDocument();
    expect(screen.getByText("host unreachable")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Reload window" }));
    expect(onReload).toHaveBeenCalledTimes(1);
  });
});
