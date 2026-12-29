import {
  act,
  cleanup as cleanupDom,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  createFakeClient,
  dispatched,
  hostDescriptor,
  noProjectProject,
  project,
  renderApp,
  thread,
} from "./support/app-flow-harness";

type Modifiers = {
  meta?: boolean;
  ctrl?: boolean;
  shift?: boolean;
  alt?: boolean;
  repeat?: boolean;
};

/** Physical `code` the keyboard module reads, so Option chords stay testable. */
function codeFor(key: string): string {
  return /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : key;
}

/** Dispatches a chord where the workbench listener runs. */
function pressChord(
  key: string,
  modifiers: Modifiers = {},
  target: HTMLElement | Document = document,
) {
  fireEvent.keyDown(target, {
    key,
    code: codeFor(key),
    metaKey: modifiers.meta ?? false,
    ctrlKey: modifiers.ctrl ?? false,
    shiftKey: modifiers.shift ?? false,
    altKey: modifiers.alt ?? false,
    repeat: modifiers.repeat ?? false,
  });
}

async function openSettings() {
  const user = userEvent.setup();
  const sidebar = await screen.findByRole("complementary", {
    name: /projects/i,
  });
  await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
  const settings = await screen.findByRole("dialog", { name: "Settings" });
  // Settings opens on Appearance; the shortcut recorder lives in Shortcuts.
  await user.click(within(settings).getByRole("button", { name: "Shortcuts" }));
  const recorder = await within(settings).findByRole("button", {
    name: "Record new thread shortcut",
  });
  return { user, settings, recorder };
}

describe("App new thread shortcut", () => {
  beforeEach(() => {
    // The store persists preferences in localStorage, so each case starts fresh.
    window.localStorage.clear();
  });

  afterEach(() => cleanupDom());

  it("Mod+N opens the project picker and the chosen project receives the draft", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });
    await screen.findByText("No conversations yet.");

    act(() => pressChord("n", { meta: true }));

    // The chord asks for a project first, with focus in the search field.
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    await waitFor(() =>
      expect(
        within(picker).getByRole("combobox", { name: "Search projects" }),
      ).toHaveFocus(),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);

    await user.click(within(picker).getByRole("option", { name: /braid/i }));
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Choose project" }),
      ).toBeNull(),
    );

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "shortcut draft",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() =>
      expect(dispatched(client, "thread_create")).toEqual([
        expect.objectContaining({ project_id: "proj-1" }),
      ]),
    );
    expect(dispatched(client, "thread_create")[0]?.workspace_mode).toBe("auto");
  });

  it("Mod+N on a host without projects offers the No Project row", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([]);
    client.http.listThreads.mockResolvedValue([]);
    client.http.getNoProject.mockResolvedValue(null);
    renderApp(client);
    const workspace = await screen.findByRole("region", {
      name: /thread workspace/i,
    });

    act(() => pressChord("n", { meta: true }));

    // No project row exists, but the scratch draft is still on offer.
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    await user.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );

    expect(dispatched(client, "thread_create")).toHaveLength(0);
    expect(
      within(workspace).getByRole("button", { name: /^project$/i }),
    ).toHaveTextContent("No Project");
  });

  it("Mod+N returns to the draft when the highlighted space is No Project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.getNoProject.mockResolvedValue(noProjectProject());
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "no-project"
        ? [
            thread({
              thread_id: "scratch-1",
              project_id: "no-project",
              title: "Scratch thread",
            }),
          ]
        : [thread()],
    );
    renderApp(client);
    const row = await screen.findByRole("button", { name: "Scratch thread" });
    row.click();
    await screen.findByRole("heading", { name: "Scratch thread" });

    act(() => pressChord("n", { meta: true }));

    // The chord asks for a project like the sidebar control does; No Project
    // must not stack a thread in a space that is not a real project.
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });
    await user.click(
      within(picker).getByRole("option", { name: /no project/i }),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
    const workspace = screen.getByRole("region", {
      name: /thread workspace/i,
    });
    expect(
      within(workspace).getByRole("button", { name: /^project$/i }),
    ).toHaveTextContent("No Project");
  });

  it("records a new chord, ignores the old default and never opens the palette while recording", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const { user, settings, recorder } = await openSettings();

    await user.click(recorder);
    expect(recorder).toHaveTextContent("Press keys…");
    // The recorder owns the chord while armed, so this keystroke updates the
    // stored chord instead of reaching the composer or a global binding.
    act(() => pressChord("u", { meta: true }, recorder));
    await waitFor(() =>
      expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
        "Mod+U",
      ),
    );
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();

    await user.click(
      within(settings).getByRole("button", {
        name: "Record new thread shortcut",
      }),
    );
    act(() => pressChord("j", { meta: true, shift: true }, recorder));
    await waitFor(() =>
      expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
        "Mod+Shift+J",
      ),
    );

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Settings" }),
      ).not.toBeInTheDocument(),
    );

    // The replaced default is inert and the recorded chord opens the picker.
    act(() => pressChord("n", { meta: true }));
    expect(
      screen.queryByRole("dialog", { name: "Choose project" }),
    ).not.toBeInTheDocument();
    act(() => pressChord("j", { meta: true, shift: true }));
    expect(
      await screen.findByRole("dialog", { name: "Choose project" }),
    ).toBeInTheDocument();
  });

  it("refuses a modifier-less recording, cancels on Escape and resets to the default", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.store.setPreferences({
      shortcuts: { newThread: "Mod+Shift+Y" },
    });
    renderApp(client);
    const { user, settings, recorder } = await openSettings();
    expect(recorder).toHaveTextContent(/Y$/);

    await user.click(recorder);
    act(() => pressChord("j", {}, recorder));
    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) =>
            /Hold Command or Control/i.test(alert.textContent ?? ""),
          ),
      ).toBe(true),
    );
    expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
      "Mod+Shift+Y",
    );

    act(() => pressChord("Escape", {}, recorder));
    expect(recorder).not.toHaveTextContent("Press keys…");
    expect(
      within(settings)
        .queryAllByRole("alert")
        .some((alert) =>
          /Hold Command or Control/i.test(alert.textContent ?? ""),
        ),
    ).toBe(false);
    // Escape cancelled only the recording; the dialog is still open.
    expect(
      screen.getByRole("dialog", { name: "Settings" }),
    ).toBeInTheDocument();

    await user.click(
      within(settings).getByRole("button", {
        name: "Reset new thread shortcut",
      }),
    );
    expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
      "Mod+N",
    );
    await waitFor(() => expect(recorder).toHaveTextContent(/N$/));
  });

  it("refuses a chord another workbench binding already owns", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const { user, settings, recorder } = await openSettings();
    expect(recorder).toHaveTextContent(/N$/);

    await user.click(recorder);
    act(() => pressChord("k", { meta: true }, recorder));

    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) =>
            /Command palette already uses that key combination/i.test(
              alert.textContent ?? "",
            ),
          ),
      ).toBe(true),
    );
    expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
      undefined,
    );
    // A refused recording never reaches the binding that owns that chord.
    expect(
      screen.queryByRole("dialog", { name: "Command palette" }),
    ).not.toBeInTheDocument();
    // The recorder stays armed so the operator can try another chord.
    expect(recorder).toHaveTextContent("Press keys…");
    act(() => pressChord("u", { meta: true }, recorder));
    await waitFor(() =>
      expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
        "Mod+U",
      ),
    );
  });

  it("refuses a key the grammar cannot store back", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const { user, settings, recorder } = await openSettings();

    await user.click(recorder);
    // `+` is the chord separator, so `Mod++` would parse back as no key at all.
    act(() => pressChord("+", { meta: true }, recorder));

    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) => /cannot be bound/i.test(alert.textContent ?? "")),
      ).toBe(true),
    );
    expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
      undefined,
    );
    expect(recorder).toHaveTextContent("Press keys…");
  });

  it("a chord another workbench binding already consumed does not also create", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    client.store.setPreferences({ shortcuts: { newThread: "Mod+K" } });
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    act(() => pressChord("k", { meta: true }));

    // The palette binding runs first and claims the chord.
    expect(
      await screen.findByRole("dialog", { name: "Command palette" }),
    ).toBeInTheDocument();
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("holding the chord does not stack empty conversations", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    act(() => {
      pressChord("n", { meta: true, repeat: true });
      pressChord("n", { meta: true, repeat: true });
    });

    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("an Option chord records and fires from the physical key code", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const { user, recorder } = await openSettings();

    await user.click(recorder);
    // macOS reports Option+J as `Dead` or a remapped glyph; the code stays KeyJ.
    act(() =>
      fireEvent.keyDown(recorder, {
        key: "∆",
        code: "KeyJ",
        altKey: true,
        metaKey: false,
        ctrlKey: false,
        shiftKey: false,
      }),
    );
    await waitFor(() =>
      expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
        "Alt+J",
      ),
    );

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Settings" }),
      ).not.toBeInTheDocument(),
    );
    act(() => pressChord("j", { alt: true }));
    expect(
      await screen.findByRole("dialog", { name: "Choose project" }),
    ).toBeInTheDocument();
  });

  it("refuses a Shifted symbol the binding could never rebuild", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    const { user, settings, recorder } = await openSettings();

    await user.click(recorder);
    // Shift+/ reports `key: "?"` with `code: "Slash"`; the stored chord would
    // be `Mod+?` and the matcher would look for an unshifted `?` key.
    act(() => pressChord("?", { meta: true, shift: true }, recorder));

    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) =>
            /letters and digits only/i.test(alert.textContent ?? ""),
          ),
      ).toBe(true),
    );
    expect(client.store.getState().preferences.shortcuts?.newThread).toBe(
      undefined,
    );
  });

  it("a chord stays inert while the project-delete confirmation is open", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });

    // Deletion lives behind the project filter's per-row actions menu.
    await user.click(screen.getByRole("button", { name: "Project filter" }));
    const filter = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    const option = await within(filter).findByRole("option", { name: "braid" });
    const row = option.closest("[data-option-value]") as HTMLElement;
    await user.hover(row);
    option.focus();
    await user.click(
      within(row).getByRole("button", { name: "Project actions" }),
    );
    await user.click(screen.getByRole("menuitem", { name: /delete project/i }));
    await screen.findByRole("dialog", { name: "Delete project" });

    act(() => pressChord("n", { meta: true }));

    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("a chord stays inert while a dialog owns the keyboard", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    await openSettings();

    act(() => pressChord("n", { meta: true }));

    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });
});
