import { fireEvent, render, screen } from "@testing-library/react";
import type { ComponentProps } from "react";
import { describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { ProviderSettingsPanel } from "../features/hosts/ProviderSettingsPanel";
import { I18nProvider } from "../lib/i18n";

function renderPanel(
  props: Partial<ComponentProps<typeof ProviderSettingsPanel>> = {},
) {
  return render(
    <ProviderSettingsPanel checks={null} availableProviders={[]} {...props} />,
  );
}

describe("ProviderSettingsPanel automatic update checks", () => {
  it("defaults to enabled with the 6 hour interval", () => {
    renderPanel({ onUpdateChecksChange: vi.fn() });

    expect(
      screen.getByRole("switch", { name: "Automatic update checks" }),
    ).toBeChecked();
    const select = screen.getByLabelText("Check frequency");
    expect(select).toHaveValue("6");
    expect(select).not.toBeDisabled();
    expect(
      screen.getByRole("option", { name: "Every 6 hours" }),
    ).toBeInTheDocument();
  });

  it("toggles the switch off while preserving the interval", () => {
    const onChange = vi.fn();
    renderPanel({
      updateChecks: { enabled: true, intervalHours: 6 },
      onUpdateChecksChange: onChange,
    });

    fireEvent.click(
      screen.getByRole("switch", { name: "Automatic update checks" }),
    );
    expect(onChange).toHaveBeenCalledWith({
      enabled: false,
      intervalHours: 6,
    });
  });

  it("changes the interval while preserving the enabled flag", () => {
    const onChange = vi.fn();
    renderPanel({
      updateChecks: { enabled: true, intervalHours: 6 },
      onUpdateChecksChange: onChange,
    });

    fireEvent.change(screen.getByLabelText("Check frequency"), {
      target: { value: "24" },
    });
    expect(onChange).toHaveBeenCalledWith({
      enabled: true,
      intervalHours: 24,
    });
  });

  it("disables the interval select when checks are off", () => {
    renderPanel({
      updateChecks: { enabled: false, intervalHours: 12 },
      onUpdateChecksChange: vi.fn(),
    });

    expect(
      screen.getByRole("switch", { name: "Automatic update checks" }),
    ).not.toBeChecked();
    expect(screen.getByLabelText("Check frequency")).toBeDisabled();
  });

  it("omits the schedule controls when no change handler is supplied", () => {
    renderPanel();
    expect(screen.queryByRole("switch")).not.toBeInTheDocument();
  });

  it("renders Chinese labels in the zh locale", () => {
    render(
      <I18nProvider language="zh">
        <ProviderSettingsPanel
          checks={null}
          availableProviders={[]}
          updateChecks={{ enabled: true, intervalHours: 6 }}
          onUpdateChecksChange={vi.fn()}
        />
      </I18nProvider>,
    );

    expect(screen.getByRole("switch", { name: "自动检查更新" })).toBeChecked();
    expect(screen.getByLabelText("检查频率")).toHaveValue("6");
    expect(screen.getByRole("option", { name: "每小时" })).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "每 6 小时" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("option", { name: "每 12 小时" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("option", { name: "每天" })).toBeInTheDocument();
  });
});

describe("HostSettingsDialog provider update schedule forwarding", () => {
  it("forwards updateChecks and onUpdateChecksChange to the providers panel", () => {
    const onChange = vi.fn();
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="providers"
        checks={null}
        availableProviders={[]}
        updateChecks={{ enabled: true, intervalHours: 12 }}
        onUpdateChecksChange={onChange}
      />,
    );

    const select = screen.getByLabelText("Check frequency");
    expect(select).toHaveValue("12");
    fireEvent.change(select, { target: { value: "1" } });
    expect(onChange).toHaveBeenCalledWith({
      enabled: true,
      intervalHours: 1,
    });

    fireEvent.click(
      screen.getByRole("switch", { name: "Automatic update checks" }),
    );
    expect(onChange).toHaveBeenLastCalledWith({
      enabled: false,
      intervalHours: 12,
    });
  });
});
