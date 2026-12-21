import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createBootstrapHarness,
  importWorkbench,
} from "./support/app-flow-harness";

describe("agent setup host switching", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => {
    document.getElementById("root")?.remove();
    vi.doUnmock("../platform");
    vi.doUnmock("react-dom/client");
    vi.doUnmock("@braid/client-runtime");
  });

  it("clears first-run guide state and the summary banner after switching hosts", async () => {
    const h = createBootstrapHarness("immediate");
    await importWorkbench(h, { onboarded: false });
    await vi.waitFor(() => expect(h.rendered).toBe(true), { timeout: 2000 });

    const start = await screen.findByRole("button", {
      name: /^Start with /,
    });
    fireEvent.click(start);
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(
      await screen.findByText(
        /^Setup complete — .* is ready and set as the default agent\.$/,
      ),
    ).toBeInTheDocument();

    const manager = h.manager as unknown as {
      select(hostId: string): boolean;
    };
    act(() => {
      manager.select("remote-1");
    });

    await waitFor(() =>
      expect(
        screen.queryByText(
          /^Setup complete — .* is ready and set as the default agent\.$/,
        ),
      ).not.toBeInTheDocument(),
    );
    expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument();
  });
});
