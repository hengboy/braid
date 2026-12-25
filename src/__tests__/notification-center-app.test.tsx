import { act, fireEvent, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import {
  approval,
  createFakeClient,
  hostDescriptor,
  project,
  renderApp,
  seedThread,
  thread,
} from "./support/app-flow-harness";

describe("Notification center workbench wiring", () => {
  it("mounts in the sidebar footer and opens the event's thread", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    seedThread(client, {
      thread_id: "thread-1",
      project_id: "proj-1",
      title: "Auth refactor",
    });
    renderApp(client);

    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    expect(
      await within(sidebar).findByRole("button", { name: "Notifications" }),
    ).toBeInTheDocument();
    act(() => {
      client.store.applyEvent(client.hostId, {
        seq: 99,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_requested",
          approval: approval({ approval_id: "a-1" }),
        },
        hook_event_id: "approval.waiting:a-1:pending",
      });
    });

    const unreadTrigger = await within(sidebar).findByRole("button", {
      name: "Notifications (1 unread)",
    });
    fireEvent.click(unreadTrigger);
    const dialog = await screen.findByRole("dialog", {
      name: "Notifications",
    });
    expect(within(dialog).getByText("Approval requested")).toBeInTheDocument();
    const row = within(dialog).getAllByTestId("notification-row")[0];
    expect(row).toBeDefined();
    if (!row) {
      return;
    }
    expect(row).toHaveTextContent("Auth refactor");
    expect(row).toHaveTextContent("braid");
    fireEvent.click(within(row).getByRole("button"));

    expect(
      await screen.findByRole("heading", { name: "Auth refactor" }),
    ).toBeInTheDocument();
    expect(
      within(sidebar).getByRole("button", { name: "Notifications" }),
    ).toBeInTheDocument();
  });
});
