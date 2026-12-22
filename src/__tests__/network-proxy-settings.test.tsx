import type {
  NetworkProxyStatus,
  UpdateNetworkProxyRequest,
} from "@braid/protocol-ts";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { NetworkProxySettingsPanel } from "../features/hosts/NetworkProxySettingsPanel";
import { I18nProvider } from "../lib/i18n";

function status(
  overrides: Partial<NetworkProxyStatus> = {},
): NetworkProxyStatus {
  return {
    mode: "auto",
    manual_url: null,
    effective_url: "http://127.0.0.1:6152",
    source: "system",
    error: null,
    ...overrides,
  };
}

describe("Network proxy settings", () => {
  it("shows detected auto proxy and saves a manual override", async () => {
    const loadStatus = vi.fn(async () => status());
    const updateStatus = vi.fn(async (body: UpdateNetworkProxyRequest) =>
      status({
        mode: body.mode,
        manual_url: body.manual_url,
        effective_url: body.manual_url,
        source: body.mode === "manual" ? "manual" : "system",
      }),
    );
    render(
      <I18nProvider language="en">
        <NetworkProxySettingsPanel
          loadStatus={loadStatus}
          updateStatus={updateStatus}
        />
      </I18nProvider>,
    );

    expect(
      await screen.findByText("http://127.0.0.1:6152"),
    ).toBeInTheDocument();
    expect(screen.getByText("System proxy")).toBeInTheDocument();
    const input = screen.getByLabelText("Proxy URL") as HTMLInputElement;
    expect(input).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: /Manual/ }));
    expect(input).not.toBeDisabled();
    expect(input.value).toBe("http://127.0.0.1:6152");
    fireEvent.change(input, {
      target: { value: "socks5://user:pass@127.0.0.1:1080" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Save proxy settings" }),
    );

    await waitFor(() =>
      expect(updateStatus).toHaveBeenCalledWith({
        mode: "manual",
        manual_url: "socks5://user:pass@127.0.0.1:1080",
      }),
    );
    expect(
      await screen.findByText("Network proxy settings saved."),
    ).toBeInTheDocument();
    expect(screen.getByText("Manual proxy")).toBeInTheDocument();
  });

  it("surfaces a save failure without dropping the typed value", async () => {
    const updateStatus = vi.fn(async () => {
      throw new Error("https:// proxy transport is not supported");
    });
    render(
      <I18nProvider language="en">
        <NetworkProxySettingsPanel
          loadStatus={async () => status()}
          updateStatus={updateStatus}
        />
      </I18nProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: /Manual/ }));
    const input = screen.getByLabelText("Proxy URL") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "http://127.0.0.1:7890" } });
    fireEvent.click(
      screen.getByRole("button", { name: "Save proxy settings" }),
    );
    expect(
      await screen.findByText("https:// proxy transport is not supported"),
    ).toBeInTheDocument();
    expect(input.value).toBe("http://127.0.0.1:7890");
  });

  it("renders the Network category in the settings dialog", async () => {
    render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          onLoadNetworkProxy={async () => status()}
          onUpdateNetworkProxy={async (body: UpdateNetworkProxyRequest) =>
            status({
              mode: body.mode,
              manual_url: body.manual_url,
              effective_url: body.manual_url,
              source: "manual",
            })
          }
        />
      </I18nProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Network" }));
    expect(
      screen.getByRole("heading", { level: 2, name: "Network" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByText("http://127.0.0.1:6152"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("network-proxy-settings")).toBeInTheDocument();
  });
});
