import type {
  HookConfigEntry,
  HooksConfigResponse,
} from "@braid/client-runtime";
import { HttpError } from "@braid/client-runtime";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  HooksSettingsPanel,
  type HooksSettingsPanelProps,
} from "../features/hosts/HooksSettingsPanel";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";

function hookEntry(overrides: Partial<HookConfigEntry> = {}): HookConfigEntry {
  return {
    id: "approval-notify",
    event: "approval.waiting",
    when: "always",
    command: "/bin/sh",
    args: ["-c", "notify-send approval"],
    cwd: "host",
    timeout_secs: 5,
    enabled: true,
    ...overrides,
  };
}

function hooksConfig(
  overrides: Partial<HooksConfigResponse> = {},
): HooksConfigResponse {
  return {
    editable: true,
    hooks: [hookEntry()],
    ...overrides,
  };
}

function renderPanel(props: HooksSettingsPanelProps) {
  return render(
    <I18nProvider language="en">
      <HooksSettingsPanel {...props} />
    </I18nProvider>,
  );
}

describe("HooksSettingsPanel", () => {
  it("shows a loading state, then the empty state and editable controls", async () => {
    let resolveLoad: (value: HooksConfigResponse) => void = () => undefined;
    const loadHooks = vi.fn(
      () =>
        new Promise<HooksConfigResponse>((resolve) => {
          resolveLoad = resolve;
        }),
    );
    renderPanel({
      loadHooks,
      saveHooks: vi.fn(async () => hooksConfig({ hooks: [] })),
      reloadHooks: vi.fn(async () => hooksConfig({ hooks: [] })),
    });
    expect(
      screen.getByText("Loading hooks configuration…"),
    ).toBeInTheDocument();

    resolveLoad(hooksConfig({ hooks: [] }));
    expect(await screen.findByTestId("hooks-empty")).toHaveTextContent(
      "No hooks configured.",
    );
    expect(screen.getByTestId("hooks-editor")).not.toBeDisabled();
    expect(screen.getByTestId("hooks-save")).toBeDisabled();
    expect(screen.getByTestId("hooks-reload")).not.toBeDisabled();
    expect(screen.queryByTestId("hooks-readonly")).not.toBeInTheDocument();
    fireEvent.change(screen.getByTestId("hooks-editor"), {
      target: { value: '[[hooks]]\nid = "draft"\nevent = "turn.ended"\n' },
    });
    expect(screen.getByTestId("hooks-save")).not.toBeDisabled();
  });

  it("shows a load failure and retries when requested", async () => {
    const loadHooks = vi
      .fn<() => Promise<HooksConfigResponse>>()
      .mockRejectedValueOnce(new Error("connection refused"))
      .mockResolvedValueOnce(hooksConfig());
    renderPanel({ loadHooks });

    expect(
      await screen.findByText("Could not load hooks configuration."),
    ).toBeInTheDocument();
    expect(screen.getByText("connection refused")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("hooks-retry"));
    expect(await screen.findByTestId("hooks-list")).toBeInTheDocument();
    expect(loadHooks).toHaveBeenCalledTimes(2);
  });

  it("renders read-only specs and disables editing when editable is false", async () => {
    const loadHooks = vi.fn(async () =>
      hooksConfig({
        editable: false,
        hooks: [
          hookEntry({ id: "first", event: "turn.ended", enabled: true }),
          hookEntry({ id: "second", event: "auth.required", enabled: false }),
        ],
      }),
    );
    renderPanel({ loadHooks, saveHooks: vi.fn(), reloadHooks: vi.fn() });

    expect(await screen.findByTestId("hooks-readonly")).toHaveTextContent(
      "Read-only — hook commands can only be edited on the local embedded host.",
    );
    expect(screen.getByTestId("hook-row-first")).toHaveTextContent(
      "turn.ended",
    );
    expect(screen.getByTestId("hook-row-first")).toHaveTextContent("Enabled");
    expect(screen.getByTestId("hook-row-second")).toHaveTextContent("Disabled");
    expect(screen.getByTestId("hooks-editor")).toBeDisabled();
    expect(screen.getByTestId("hooks-save")).toBeDisabled();
    expect(screen.getByTestId("hooks-reload")).toBeDisabled();
  });

  it("saves a candidate hooks.toml and shows the activated specs", async () => {
    const saveHooks = vi.fn(async (contents: string) => {
      expect(contents).toContain("[[hooks]]");
      return hooksConfig({
        hooks: [hookEntry({ id: "saved-hook", event: "turn.ended" })],
      });
    });
    renderPanel({
      loadHooks: async () => hooksConfig({ hooks: [] }),
      saveHooks,
    });

    const editor = await screen.findByTestId("hooks-editor");
    const draft = '[[hooks]]\nid = "saved-hook"\nevent = "turn.ended"\n';
    fireEvent.change(editor, { target: { value: draft } });
    fireEvent.click(screen.getByTestId("hooks-save"));

    await waitFor(() => expect(saveHooks).toHaveBeenCalledWith(draft));
    expect(await screen.findByTestId("hook-row-saved-hook")).toHaveTextContent(
      "turn.ended",
    );
    expect(screen.getByTestId("hooks-feedback")).toHaveTextContent(
      "Hooks configuration saved.",
    );
    expect(screen.getByTestId("hooks-editor")).toHaveValue("");
  });

  it("shows the server validation error and keeps the typed TOML", async () => {
    const saveHooks = vi.fn(async () => {
      throw new Error('invalid hooks document: unknown event "turn.exploded"');
    });
    renderPanel({
      loadHooks: async () => hooksConfig(),
      saveHooks,
    });

    const editor = await screen.findByTestId("hooks-editor");
    const draft = '[[hooks]]\nevent = "turn.exploded"\n';
    fireEvent.change(editor, { target: { value: draft } });
    fireEvent.click(screen.getByTestId("hooks-save"));

    expect(
      await screen.findByText(
        'invalid hooks document: unknown event "turn.exploded"',
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId("hooks-feedback")).toHaveAttribute(
      "role",
      "alert",
    );
    expect(editor).toHaveValue(draft);
    expect(screen.getByTestId("hook-row-approval-notify")).toBeInTheDocument();
  });

  it("surfaces a 403 refusal from the host verbatim", async () => {
    const saveHooks = vi.fn(async () => {
      throw new HttpError(403, {
        code: "forbidden",
        message:
          "hook configuration can only be edited on the local embedded host",
        detail: null,
      });
    });
    renderPanel({
      loadHooks: async () => hooksConfig(),
      saveHooks,
    });

    await screen.findByTestId("hooks-editor");
    fireEvent.change(screen.getByTestId("hooks-editor"), {
      target: { value: '[[hooks]]\nid = "refused"\nevent = "turn.ended"\n' },
    });
    fireEvent.click(screen.getByTestId("hooks-save"));
    expect(
      await screen.findByText(
        "hook configuration can only be edited on the local embedded host",
      ),
    ).toBeInTheDocument();
    expect(screen.getByTestId("hooks-save")).not.toBeDisabled();
  });

  it("reloads hooks.toml and reports reload failures while keeping active specs", async () => {
    const reloadHooks = vi
      .fn<() => Promise<HooksConfigResponse>>()
      .mockResolvedValueOnce(
        hooksConfig({ hooks: [hookEntry({ id: "reloaded-hook" })] }),
      )
      .mockRejectedValueOnce(new Error("hooks.toml is invalid"));
    renderPanel({
      loadHooks: async () => hooksConfig({ hooks: [] }),
      reloadHooks,
    });

    await screen.findByTestId("hooks-empty");
    fireEvent.click(screen.getByTestId("hooks-reload"));
    expect(
      await screen.findByTestId("hook-row-reloaded-hook"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("hooks-feedback")).toHaveTextContent(
      "Hooks reloaded from hooks.toml.",
    );

    fireEvent.click(screen.getByTestId("hooks-reload"));
    expect(
      await screen.findByText("hooks.toml is invalid"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("hook-row-reloaded-hook")).toBeInTheDocument();
  });

  it("renders inside the Hosts settings pane without adding a new category", async () => {
    const loadHooks = vi.fn(async () => hooksConfig());
    render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="hosts"
          descriptor={makeHostDescriptor()}
          onLoadHooks={loadHooks}
          onSaveHooks={vi.fn(async () => hooksConfig())}
          onReloadHooks={vi.fn(async () => hooksConfig())}
        />
      </I18nProvider>,
    );

    expect(await screen.findByTestId("hooks-settings")).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { level: 3, name: "Hooks" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("hooks-list")).toHaveTextContent(
      "approval-notify",
    );
    const nav = screen.getByRole("navigation", {
      name: "Settings categories",
    });
    expect(within(nav).getAllByRole("button")).toHaveLength(12);
    expect(within(nav).queryByRole("button", { name: "Hooks" })).toBeNull();
  });

  it("renders Chinese copy for the read-only state", async () => {
    render(
      <I18nProvider language="zh">
        <HooksSettingsPanel
          loadHooks={async () => hooksConfig({ editable: false })}
        />
      </I18nProvider>,
    );

    expect(await screen.findByTestId("hooks-readonly")).toHaveTextContent(
      "只读 — Hook 命令只能在本地嵌入式主机上编辑。",
    );
    expect(screen.getByTestId("hooks-save")).toHaveTextContent("保存 Hooks");
    expect(screen.getByTestId("hooks-reload")).toHaveTextContent(
      "从文件重新加载",
    );
  });
});
