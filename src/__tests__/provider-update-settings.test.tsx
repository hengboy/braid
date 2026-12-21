import type { ProviderSummary } from "@braid/protocol-ts";
import { fireEvent, render, screen, within } from "@testing-library/react";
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

function setupProvider(
  providerId: string,
  status: ProviderSummary["health"]["status"],
  detail: string | null = null,
  displayName?: string,
): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: displayName ?? providerId,
    version: null,
    health: { status, detail },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: [],
    },
    models: [],
  };
}

describe("ProviderSettingsPanel agent setup section", () => {
  it("lists first-class providers in preview order and routes setup actions", () => {
    const onOpenSetup = vi.fn();
    renderPanel({
      availableProviders: [
        setupProvider("antigravity", "error", "probe failed"),
        setupProvider("opencode", "not_installed"),
        setupProvider("codex", "unauthenticated", "2.0.0"),
        setupProvider("claude", "ready", "1.0.0", ""),
        setupProvider("claude_sdk", "ready"),
      ],
      onOpenSetup,
    });

    const section = screen.getByRole("region", { name: "Agent setup" });
    expect(
      within(section).getByRole("heading", { name: "Agent setup" }),
    ).toBeInTheDocument();
    const rows = Array.from(
      section.querySelectorAll<HTMLElement>("li[data-setup-provider-id]"),
    );
    expect(
      rows.map((row) => row.getAttribute("data-setup-provider-id")),
    ).toEqual(["claude", "codex", "opencode", "antigravity"]);
    expect(within(section).getByText("Claude Code")).toBeInTheDocument();
    expect(within(section).getByText("1.0.0")).toBeInTheDocument();
    expect(within(section).getByText("Ready")).toBeInTheDocument();
    expect(within(section).queryByText("claude_sdk")).not.toBeInTheDocument();

    fireEvent.click(
      within(section).getByRole("button", { name: "Open first-run guide" }),
    );
    expect(onOpenSetup).toHaveBeenLastCalledWith();

    fireEvent.click(
      within(rows[1] as HTMLElement).getByRole("button", { name: "Sign in" }),
    );
    expect(onOpenSetup).toHaveBeenLastCalledWith("codex");
    fireEvent.click(
      within(rows[2] as HTMLElement).getByRole("button", { name: "Set up" }),
    );
    expect(onOpenSetup).toHaveBeenLastCalledWith("opencode");
    fireEvent.click(
      within(rows[3] as HTMLElement).getByRole("button", { name: "Details" }),
    );
    expect(onOpenSetup).toHaveBeenLastCalledWith("antigravity");
  });

  it("shows Checking for unknown and disables setup on remote hosts", () => {
    const onOpenSetup = vi.fn();
    renderPanel({
      availableProviders: [
        setupProvider("claude", "unknown"),
        setupProvider("codex", "not_installed"),
      ],
      onOpenSetup,
      agentSetupEnabled: false,
    });

    const section = screen.getByRole("region", { name: "Agent setup" });
    expect(within(section).getByText("Checking…")).toBeInTheDocument();
    const guide = within(section).getByRole("button", {
      name: "Open first-run guide",
    });
    expect(guide).toBeDisabled();
    expect(guide).toHaveAttribute(
      "title",
      "This connection cannot manage agents.",
    );
    const setUp = within(section).getByRole("button", { name: "Set up" });
    expect(setUp).toBeDisabled();
    expect(setUp).toHaveAttribute(
      "title",
      "This connection cannot manage agents.",
    );
    fireEvent.click(guide);
    fireEvent.click(setUp);
    expect(onOpenSetup).not.toHaveBeenCalled();
  });

  it("forwards first-run guide props through HostSettingsDialog", () => {
    const onOpenFirstRunGuide = vi.fn();
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="providers"
        checks={null}
        availableProviders={[setupProvider("codex", "unauthenticated")]}
        onOpenFirstRunGuide={onOpenFirstRunGuide}
        agentSetupEnabled
      />,
    );

    const section = screen.getByRole("region", { name: "Agent setup" });
    fireEvent.click(within(section).getByRole("button", { name: "Sign in" }));
    expect(onOpenFirstRunGuide).toHaveBeenLastCalledWith("codex");
    fireEvent.click(
      within(section).getByRole("button", { name: "Open first-run guide" }),
    );
    expect(onOpenFirstRunGuide).toHaveBeenLastCalledWith();
  });
});
