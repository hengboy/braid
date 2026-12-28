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
  hostDescriptor,
  openThread,
  project,
  renderApp,
  thread,
} from "./support/app-flow-harness";

function fieldText(field: HTMLElement): string {
  let text = "";
  for (const node of Array.from(field.childNodes)) {
    if (node.nodeType === 3) {
      text += (node as Text).data;
      continue;
    }
    const element = node as HTMLElement;
    if (element.tagName === "BR") {
      if (element.hasAttribute("data-composer-placeholder")) {
        continue;
      }
      text += "\n";
    }
  }
  return text;
}

function pressChord(
  key: string,
  modifiers: { meta?: boolean } = {},
  target: HTMLElement | Document = document,
) {
  fireEvent.keyDown(target, {
    key,
    code: `Key${key.toUpperCase()}`,
    metaKey: modifiers.meta ?? false,
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
  });
}

async function openShortcuts() {
  const user = userEvent.setup();
  const sidebar = await screen.findByRole("complementary", {
    name: /projects/i,
  });
  await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
  const settings = await screen.findByRole("dialog", { name: "Settings" });
  await user.click(within(settings).getByRole("button", { name: "Shortcuts" }));
  const undoRecorder = await within(settings).findByRole("button", {
    name: "Record undo input shortcut",
  });
  const newThreadRecorder = within(settings).getByRole("button", {
    name: "Record new thread shortcut",
  });
  return { user, settings, undoRecorder, newThreadRecorder };
}

describe("App composer undo shortcut", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  afterEach(() => cleanupDom());

  it("configures the composer undo chord in Settings and applies it to the input", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    await openThread("Auth refactor");
    const field = screen.getByRole("textbox", { name: "Message" });

    const { user, undoRecorder } = await openShortcuts();
    expect(undoRecorder).toHaveTextContent(/Z$/);

    await user.click(undoRecorder);
    act(() => pressChord("u", { meta: true }, undoRecorder));
    await waitFor(() =>
      expect(client.store.getState().preferences.shortcuts?.composerUndo).toBe(
        "Mod+U",
      ),
    );

    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Settings" }),
      ).not.toBeInTheDocument(),
    );

    await user.type(field, "abc");
    expect(fieldText(field)).toBe("abc");

    // The replaced default no longer undoes; the recorded chord does.
    act(() => pressChord("z", { meta: true }, field));
    expect(fieldText(field)).toBe("abc");
    act(() => pressChord("u", { meta: true }, field));
    expect(fieldText(field)).toBe("");
  });

  it("refuses chords already owned by the sibling shortcut", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    renderApp(client);
    await screen.findByRole("region", { name: /thread workspace/i });
    const { user, settings, undoRecorder, newThreadRecorder } =
      await openShortcuts();

    await user.click(undoRecorder);
    act(() => pressChord("n", { meta: true }, undoRecorder));
    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) =>
            /New thread already uses that key combination/i.test(
              alert.textContent ?? "",
            ),
          ),
      ).toBe(true),
    );
    expect(
      client.store.getState().preferences.shortcuts?.composerUndo,
    ).toBeUndefined();
    act(() => pressChord("Escape", {}, undoRecorder));

    await user.click(newThreadRecorder);
    act(() => pressChord("z", { meta: true }, newThreadRecorder));
    await waitFor(() =>
      expect(
        within(settings)
          .queryAllByRole("alert")
          .some((alert) =>
            /Undo input already uses that key combination/i.test(
              alert.textContent ?? "",
            ),
          ),
      ).toBe(true),
    );
    expect(
      client.store.getState().preferences.shortcuts?.newThread,
    ).toBeUndefined();
  });
});
