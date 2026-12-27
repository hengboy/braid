import type {
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginUiTreeNode,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { PluginComponentsRenderer, PluginPanelView } from "../features/plugins";

function node(
  kind: string,
  extra: Partial<PluginUiTreeNode> = {},
): PluginUiTreeNode {
  return { kind, children: [], ...extra };
}

describe("plugin UI DSL layout and display primitives", () => {
  it("renders sections, tabs, grids, dividers, tables and empty states", async () => {
    const user = userEvent.setup();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      node("section", {
        label: "Advanced",
        description: "Collapsed by default",
        collapsible: true,
        collapsed: true,
        children: [node("text", { text: "Hidden child" })],
      }),
      node("tabs", {
        id: "mode",
        label: "Mode",
        value: "alpha",
        on_change_action_id: "mode.changed",
        options: [
          { value: "alpha", label: "Alpha" },
          { value: "beta", label: "Beta" },
        ],
        children: [node("text", { text: "Tab content" })],
      }),
      node("grid", {
        columns: 9,
        children: [node("text", { text: "Cell one" })],
      }),
      node("grid", {
        columns: 0,
        children: [node("text", { text: "Cell two" })],
      }),
      node("divider"),
      node("table", {
        label: "Runs",
        table_columns: [
          { key: "name", label: "Name" },
          { key: "status", label: "Status" },
        ],
        table_rows: [
          { cells: ["Alpha", "Ready"], action_id: "row.open" },
          { cells: ["Beta", "Idle"] },
        ],
      }),
      node("empty_state", {
        icon: "https://evil.example/icon.svg",
        label: "Nothing here",
        text: "Add an item to get started",
      }),
    ];
    const view = render(
      <PluginComponentsRenderer nodes={nodes} onAction={onAction} />,
    );

    const toggle = screen.getByRole("button", { name: "Advanced" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Hidden child")).toBeNull();
    expect(screen.getByText("Collapsed by default")).toBeInTheDocument();
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Hidden child")).toBeInTheDocument();

    expect(screen.getByRole("tablist", { name: "Mode" })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Alpha" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(screen.getByRole("tab", { name: "Beta" })).toHaveAttribute(
      "aria-selected",
      "false",
    );
    expect(screen.getByText("Tab content")).toBeInTheDocument();
    await user.click(screen.getByRole("tab", { name: "Beta" }));
    expect(screen.getByRole("tab", { name: "Beta" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(onAction).toHaveBeenCalledWith("mode.changed", {
      field_id: "mode",
      value: "beta",
      form_values: { mode: "beta" },
    });

    expect(
      view.container.querySelector('[data-plugin-grid-columns="4"]'),
    ).not.toBeNull();
    expect(
      view.container.querySelector('[data-plugin-grid-columns="1"]'),
    ).not.toBeNull();
    expect(screen.getByRole("separator")).toBeInTheDocument();

    const table = screen.getByRole("table");
    expect(
      within(table).getByRole("columnheader", { name: "Name" }),
    ).toBeInTheDocument();
    expect(
      within(table).getByRole("columnheader", { name: "Status" }),
    ).toBeInTheDocument();
    expect(within(table).getByText("Alpha")).toBeInTheDocument();
    expect(within(table).getByText("Idle")).toBeInTheDocument();
    await user.click(within(table).getByText("Alpha"));
    expect(onAction).toHaveBeenCalledWith("row.open", { mode: "beta" });

    expect(screen.getByText("Nothing here")).toBeInTheDocument();
    expect(screen.getByText("Add an item to get started")).toBeInTheDocument();
    expect(view.container.querySelector("img")).toBeNull();
  });
});

describe("plugin UI DSL form primitives", () => {
  it("renders enhanced inputs, textarea, select with custom option, switch and checkbox", async () => {
    const user = userEvent.setup();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      node("input", {
        id: "age",
        label: "Age",
        input_type: "number",
        min: 1,
        max: 10,
        step: 0.5,
        required: true,
        placeholder: "Age in years",
        suggestions: ["2", "7"],
        error: "Out of range",
      }),
      node("input", {
        id: "secret",
        label: "Secret",
        input_type: "password",
        disabled: true,
      }),
      node("input", {
        id: "query",
        label: "Query",
        input_type: "search",
        required: true,
      }),
      node("textarea", {
        id: "notes",
        label: "Notes",
        rows: 4,
        monospace: true,
        placeholder: "Write notes",
        error: "Too long",
      }),
      node("select", {
        id: "mode",
        label: "Mode",
        value: "a",
        options: [
          { value: "a", label: "Alpha", description: "First" },
          { value: "b", label: "Beta" },
        ],
        allow_custom: true,
        custom_placeholder: "Type custom",
        on_change_action_id: "mode.changed",
      }),
      node("switch", {
        id: "enabled",
        label: "Enabled",
        description: "Turn it on",
        checked: true,
        on_change_action_id: "enabled.changed",
      }),
      node("checkbox", {
        id: "agree",
        label: "Agree",
        description: "Accept terms",
        checked: false,
        on_change_action_id: "agree.changed",
      }),
    ];
    const view = render(
      <PluginComponentsRenderer nodes={nodes} onAction={onAction} />,
    );

    const age = screen.getByRole("spinbutton", { name: "Age" });
    expect(age).toHaveAttribute("min", "1");
    expect(age).toHaveAttribute("max", "10");
    expect(age).toHaveAttribute("step", "0.5");
    expect(age).toBeRequired();
    expect(age).toHaveAttribute("placeholder", "Age in years");
    const listId = age.getAttribute("list");
    expect(listId).toBeTruthy();
    const datalist = view.container.querySelector(`datalist#${listId}`);
    expect(datalist).not.toBeNull();
    expect(
      Array.from(datalist?.querySelectorAll("option") ?? []).map((option) =>
        option.getAttribute("value"),
      ),
    ).toEqual(["2", "7"]);
    expect(screen.getAllByRole("alert")[0]).toHaveTextContent("Out of range");

    const secret = screen.getByLabelText("Secret");
    expect(secret).toHaveAttribute("type", "password");
    expect(secret).toBeDisabled();

    const query = screen.getByRole("searchbox", { name: "Query" });
    expect(query).toHaveAttribute("type", "search");
    expect(query).toBeRequired();

    const notes = screen.getByLabelText("Notes");
    expect(notes.tagName).toBe("TEXTAREA");
    expect(notes).toHaveAttribute("rows", "4");
    expect(notes).toHaveAttribute("placeholder", "Write notes");
    expect(notes.className).toContain("font-mono");
    expect(screen.getByText("Too long")).toHaveAttribute("role", "alert");

    const select = screen.getByRole("combobox", { name: "Mode" });
    expect(select).toHaveValue("a");
    await user.selectOptions(select, "b");
    expect(onAction).toHaveBeenCalledWith("mode.changed", {
      field_id: "mode",
      value: "b",
      form_values: {
        age: "",
        secret: "",
        query: "",
        notes: "",
        mode: "b",
        enabled: true,
        agree: false,
      },
    });
    await user.selectOptions(
      select,
      screen.getByRole("option", { name: "Custom" }),
    );
    const custom = screen.getByRole("textbox", { name: "Mode" });
    expect(custom).toHaveAttribute("placeholder", "Type custom");
    await user.type(custom, "gamma");
    await waitFor(() =>
      expect(onAction).toHaveBeenLastCalledWith("mode.changed", {
        field_id: "mode",
        value: "gamma",
        form_values: {
          age: "",
          secret: "",
          query: "",
          notes: "",
          mode: "gamma",
          enabled: true,
          agree: false,
        },
      }),
    );

    const enabled = screen.getByRole("switch", { name: "Enabled" });
    expect(enabled).toHaveAttribute("aria-checked", "true");
    expect(screen.getByText("Turn it on")).toBeInTheDocument();
    await user.click(enabled);
    expect(enabled).toHaveAttribute("aria-checked", "false");
    expect(onAction).toHaveBeenLastCalledWith("enabled.changed", {
      field_id: "enabled",
      value: false,
      form_values: {
        age: "",
        secret: "",
        query: "",
        notes: "",
        mode: "gamma",
        enabled: false,
        agree: false,
      },
    });

    const agree = screen.getByRole("checkbox", { name: "Agree" });
    expect(agree).not.toBeChecked();
    expect(screen.getByText("Accept terms")).toBeInTheDocument();
    await user.click(agree);
    expect(agree).toBeChecked();
    expect(onAction).toHaveBeenLastCalledWith("agree.changed", {
      field_id: "agree",
      value: true,
      form_values: {
        age: "",
        secret: "",
        query: "",
        notes: "",
        mode: "gamma",
        enabled: false,
        agree: true,
      },
    });
  });

  it("debounces text input and textarea change actions and clears timers on unmount", async () => {
    vi.useFakeTimers();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      node("input", {
        id: "name",
        label: "Name",
        on_change_action_id: "name.changed",
      }),
      node("textarea", {
        id: "bio",
        label: "Bio",
        on_change_action_id: "bio.changed",
      }),
      node("select", {
        id: "status",
        label: "Status",
        value: "draft",
        options: [
          { value: "draft", label: "Draft" },
          { value: "ready", label: "Ready" },
        ],
        on_change_action_id: "status.changed",
      }),
    ];
    const view = render(
      <PluginComponentsRenderer nodes={nodes} onAction={onAction} />,
    );

    const name = screen.getByLabelText("Name");
    fireEvent.change(name, { target: { value: "Ad" } });
    expect(onAction).not.toHaveBeenCalled();
    vi.advanceTimersByTime(249);
    expect(onAction).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(onAction).toHaveBeenCalledWith("name.changed", {
      field_id: "name",
      value: "Ad",
      form_values: { name: "Ad", bio: "", status: "draft" },
    });

    onAction.mockClear();
    fireEvent.change(name, { target: { value: "Ada" } });
    fireEvent.change(name, { target: { value: "Adam" } });
    vi.advanceTimersByTime(250);
    expect(onAction).toHaveBeenCalledTimes(1);
    expect(onAction).toHaveBeenCalledWith("name.changed", {
      field_id: "name",
      value: "Adam",
      form_values: { name: "Adam", bio: "", status: "draft" },
    });

    onAction.mockClear();
    const bio = screen.getByLabelText("Bio");
    fireEvent.change(bio, { target: { value: "Hello" } });
    expect(onAction).not.toHaveBeenCalled();
    vi.advanceTimersByTime(250);
    expect(onAction).toHaveBeenCalledWith("bio.changed", {
      field_id: "bio",
      value: "Hello",
      form_values: { name: "Adam", bio: "Hello", status: "draft" },
    });

    onAction.mockClear();
    fireEvent.change(name, { target: { value: "Unmounted" } });
    view.unmount();
    vi.advanceTimersByTime(300);
    expect(onAction).not.toHaveBeenCalled();

    vi.useRealTimers();
  });
});

describe("plugin UI DSL server default updates", () => {
  it("overwrites changed server defaults while preserving unchanged local edits", async () => {
    const user = userEvent.setup();
    const selectNode = (value: string) =>
      node("select", {
        id: "mode",
        label: "Mode",
        value,
        options: [
          { value: "a", label: "Alpha" },
          { value: "b", label: "Beta" },
        ],
      });
    const inputNode = (value: string) =>
      node("input", { id: "name", label: "Name", value });
    const view = render(
      <PluginComponentsRenderer
        nodes={[selectNode("a"), inputNode("Server")]}
      />,
    );

    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveValue("a");
    const name = screen.getByLabelText("Name");
    expect(name).toHaveValue("Server");
    await user.clear(name);
    await user.type(name, "Local edit");
    expect(name).toHaveValue("Local edit");

    view.rerender(
      <PluginComponentsRenderer
        nodes={[selectNode("b"), inputNode("Server")]}
      />,
    );
    expect(screen.getByRole("combobox", { name: "Mode" })).toHaveValue("b");
    expect(screen.getByLabelText("Name")).toHaveValue("Local edit");

    view.rerender(
      <PluginComponentsRenderer
        nodes={[selectNode("b"), inputNode("Remote")]}
      />,
    );
    expect(screen.getByLabelText("Name")).toHaveValue("Remote");
  });

  it("leaves custom selection mode when a server update selects a listed option", async () => {
    const user = userEvent.setup();
    const modelNode = (value: string, label: string) =>
      node("select", {
        id: "model",
        label: "Model",
        value,
        allow_custom: true,
        options: [{ value, label }],
        on_change_action_id: "model.changed",
      });
    const view = render(
      <PluginComponentsRenderer nodes={[modelNode("a", "Alpha")]} />,
    );
    await user.selectOptions(
      screen.getByRole("combobox", { name: "Model" }),
      screen.getByRole("option", { name: "Custom" }),
    );
    expect(screen.getByRole("textbox", { name: "Model" })).toBeInTheDocument();
    view.rerender(
      <PluginComponentsRenderer nodes={[modelNode("b", "Beta")]} />,
    );
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Model" })).toHaveValue("b"),
    );
    expect(screen.queryByRole("textbox", { name: "Model" })).toBeNull();
  });
});

describe("plugin UI DSL action button", () => {
  it("renders a whitelisted icon and confirms before firing the action", async () => {
    const user = userEvent.setup();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      node("button", {
        id: "remove",
        label: "Remove item",
        tone: "danger",
        icon: "terminal",
        action_id: "item.remove",
        confirm: {
          title: "Remove this item?",
          message: "This cannot be undone.",
          confirm_label: "Remove now",
          cancel_label: "Keep it",
        },
      }),
      node("button", {
        id: "disabled",
        label: "Disabled action",
        action_id: "item.disabled",
        disabled: true,
      }),
    ];
    const view = render(
      <PluginComponentsRenderer nodes={nodes} onAction={onAction} />,
    );

    const button = screen.getByRole("button", { name: "Remove item" });
    expect(
      button.querySelector('[data-plugin-icon="terminal"]'),
    ).not.toBeNull();
    expect(
      screen.getByRole("button", { name: "Disabled action" }),
    ).toBeDisabled();
    expect(view.container.querySelector("img")).toBeNull();

    await user.click(button);
    expect(onAction).not.toHaveBeenCalled();
    const dialog = await screen.findByRole("dialog", {
      name: "Remove this item?",
    });
    expect(
      within(dialog).getByText("This cannot be undone."),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Keep it" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Remove this item?" }),
      ).toBeNull(),
    );
    expect(onAction).not.toHaveBeenCalled();

    await user.click(button);
    const confirmDialog = await screen.findByRole("dialog", {
      name: "Remove this item?",
    });
    await user.click(
      within(confirmDialog).getByRole("button", { name: "Remove now" }),
    );
    await waitFor(() =>
      expect(onAction).toHaveBeenCalledWith("item.remove", {}),
    );
  });
});

describe("PluginPanelView dialog, toast and navigation handling", () => {
  function panelClient(
    actionResponses: PluginPanelActionResponse[],
    panelNodes: PluginUiTreeNode[] = [
      node("button", { action_id: "open", label: "Open dialog" }),
    ],
  ) {
    const invokePluginPanelAction = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request: PluginPanelActionRequest,
      ): Promise<PluginPanelActionResponse> =>
        actionResponses.shift() ?? {
          ok: true,
          close_dialog: false,
          nodes: null,
        },
    );
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => ({
        title: "Panel",
        nodes: panelNodes,
        updated_at: 1,
      }),
    );
    return {
      renderPluginPanel,
      invokePluginPanelAction,
    };
  }

  it("opens a dialog, shows a toast and keeps Escape on the topmost layer", async () => {
    const user = userEvent.setup();
    const outerDismiss = vi.fn();
    const onNavigation = vi.fn();
    function OuterLayer() {
      useEscapeDismiss(true, outerDismiss);
      return null;
    }
    const client = panelClient([
      {
        ok: true,
        close_dialog: false,
        nodes: null,
        toast: { tone: "warning", message: "Check the values" },
        navigation: { kind: "open_panel", panel_id: "details" },
        dialog: {
          id: "dialog-1",
          title: "Plugin dialog",
          description: "Dialog details",
          size: "lg",
          nodes: [node("text", { text: "Dialog body" })],
        },
      },
    ]);
    render(
      <>
        <OuterLayer />
        <PluginPanelView
          client={client}
          pluginKey="acme.demo"
          panelId="main"
          onNavigation={onNavigation}
        />
      </>,
    );

    const openButton = await screen.findByRole("button", {
      name: "Open dialog",
    });
    await user.click(openButton);

    const dialog = await screen.findByRole("dialog", {
      name: "Plugin dialog",
    });
    expect(within(dialog).getByText("Dialog details")).toBeInTheDocument();
    expect(within(dialog).getByText("Dialog body")).toBeInTheDocument();
    expect(await screen.findByText("Check the values")).toBeInTheDocument();
    expect(onNavigation).toHaveBeenCalledWith({
      kind: "open_panel",
      panel_id: "details",
    });

    fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Plugin dialog" }),
      ).toBeNull(),
    );
    expect(outerDismiss).not.toHaveBeenCalled();

    fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(outerDismiss).toHaveBeenCalledTimes(1));
  });

  it("runs dialog actions through the same handler and closes on close_dialog", async () => {
    const user = userEvent.setup();
    const client = panelClient([
      {
        ok: true,
        close_dialog: false,
        nodes: null,
        dialog: {
          id: "dialog-2",
          title: "Dialog with action",
          nodes: [
            node("button", { action_id: "dialog.action", label: "Confirm" }),
          ],
        },
      },
      { ok: true, close_dialog: true, nodes: null, message: "Closed." },
    ]);
    render(
      <PluginPanelView
        client={client}
        pluginKey="acme.demo"
        panelId="main"
        threadId="thread-1"
        projectId="proj-1"
        scope="thread"
      />,
    );

    await user.click(
      await screen.findByRole("button", { name: "Open dialog" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Dialog with action",
    });
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    await waitFor(() =>
      expect(client.invokePluginPanelAction).toHaveBeenLastCalledWith(
        "acme.demo",
        "main",
        {
          action_id: "dialog.action",
          payload: {},
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: null,
          scope: "thread",
          locale: "en",
          tab: null,
        },
      ),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Dialog with action" }),
      ).toBeNull(),
    );
  });
});

describe("plugin UI DSL tabs, interactive cards and responsive grids", () => {
  it("renders only the selected valued tab panel and keeps unvalued children", async () => {
    const user = userEvent.setup();
    const nodes: PluginUiTreeNode[] = [
      node("tabs", {
        id: "tab",
        label: "Sections",
        value: "alpha",
        options: [
          { value: "alpha", label: "Alpha" },
          { value: "beta", label: "Beta" },
        ],
        children: [
          node("stack", {
            value: "alpha",
            children: [node("text", { text: "Alpha panel" })],
          }),
          node("stack", {
            value: "beta",
            children: [node("text", { text: "Beta panel" })],
          }),
          node("text", { text: "Always visible" }),
        ],
      }),
    ];
    render(<PluginComponentsRenderer nodes={nodes} />);
    expect(screen.getByText("Alpha panel")).toBeInTheDocument();
    expect(screen.queryByText("Beta panel")).toBeNull();
    expect(screen.getByText("Always visible")).toBeInTheDocument();

    await user.click(screen.getByRole("tab", { name: "Beta" }));
    expect(screen.queryByText("Alpha panel")).toBeNull();
    expect(screen.getByText("Beta panel")).toBeInTheDocument();
    expect(screen.getByText("Always visible")).toBeInTheDocument();
  });

  it("fires a card action from click and keyboard with form values", async () => {
    const user = userEvent.setup();
    const onAction = vi.fn(async () => undefined);
    const nodes: PluginUiTreeNode[] = [
      node("input", { id: "note", label: "Note", value: "draft" }),
      node("card", {
        id: "role.scout",
        label: "Scout",
        action_id: "role.open.scout",
        children: [node("text", { text: "Read-only scout" })],
      }),
    ];
    render(<PluginComponentsRenderer nodes={nodes} onAction={onAction} />);
    const card = screen.getByRole("button", { name: "Scout" });
    expect(card.tagName).toBe("BUTTON");

    await user.click(card);
    expect(onAction).toHaveBeenCalledWith("role.open.scout", { note: "draft" });

    onAction.mockClear();
    fireEvent.keyDown(card, { key: "Enter" });
    await waitFor(() =>
      expect(onAction).toHaveBeenCalledWith("role.open.scout", {
        note: "draft",
      }),
    );

    onAction.mockClear();
    fireEvent.keyDown(card, { key: " " });
    await waitFor(() =>
      expect(onAction).toHaveBeenCalledWith("role.open.scout", {
        note: "draft",
      }),
    );
  });

  it("uses a responsive three-column grid with 10px gaps", () => {
    const view = render(
      <PluginComponentsRenderer
        nodes={[
          node("grid", {
            columns: 3,
            children: [node("text", { text: "Cell" })],
          }),
        ]}
      />,
    );
    const grid = view.container.querySelector('[data-plugin-grid-columns="3"]');
    expect(grid).not.toBeNull();
    expect(grid?.className).toContain("min-[761px]:grid-cols-2");
    expect(grid?.className).toContain("min-[1001px]:grid-cols-3");
    expect(grid?.className).toContain("gap-2.5");
  });
});
