import { act, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  backgroundTaskSummary,
  createFakeClient,
  hostDescriptor,
  hotSnapshot,
  openThread,
  renderApp,
  seedThread,
  thread,
  turn,
} from "./support/app-flow-harness";

const renderCounts = vi.hoisted(() => ({ composer: 0 }));

vi.mock("@/features/thread/Composer", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("@/features/thread/Composer")>();
  return {
    ...actual,
    Composer: (props: Parameters<typeof actual.Composer>[0]) => {
      renderCounts.composer += 1;
      return actual.Composer(props);
    },
  };
});

async function settle(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
}

describe("live hot delta isolation", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("streams hot text into the timeline without re-rendering the composer shell", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-live", title: "Live thread", status: "working" },
      {
        turns: [
          turn({
            thread_id: "thread-live",
            status: "running",
            finished_at: null,
            started_at: Date.now(),
          }),
        ],
        hot: hotSnapshot({ turn_id: "turn-1", delta_seq: 1, active_tools: [] }),
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-live",
        title: "Live thread",
        status: "working",
      }),
    ]);

    renderApp(client);
    await openThread("Live thread");
    await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await settle();
    expect(renderCounts.composer).toBeGreaterThan(0);

    const composerRenders = renderCounts.composer;
    const chunks = ["alpha", " beta", " gamma"];
    for (const [index, chunk] of chunks.entries()) {
      act(() => {
        client.emit({
          seq: index + 1,
          stream_id: "thread:thread-live",
          event: {
            type: "text_delta",
            thread_id: "thread-live",
            turn_id: "turn-1",
            delta_seq: index + 2,
            text: chunk,
          },
        });
      });
    }

    expect(await screen.findByText("alpha beta gamma")).toBeInTheDocument();
    await settle();
    expect(renderCounts.composer).toBe(composerRenders);
    await waitFor(() => expect(renderCounts.composer).toBe(composerRenders));
  });

  it("ignores background task progress for another thread without losing its sidebar running marker", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-live", title: "Live thread", status: "working" },
      {
        turns: [
          turn({
            thread_id: "thread-live",
            status: "running",
            finished_at: null,
            started_at: Date.now(),
          }),
        ],
        hot: hotSnapshot({ turn_id: "turn-1", delta_seq: 1, active_tools: [] }),
      },
    );
    seedThread(client, {
      thread_id: "thread-bg",
      title: "Background thread",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-live",
        title: "Live thread",
        status: "working",
      }),
      thread({
        thread_id: "thread-bg",
        title: "Background thread",
        status: "idle",
      }),
    ]);

    renderApp(client);
    await openThread("Live thread");
    await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await settle();

    const backgroundCard = () =>
      document.querySelector('[data-thread-card][data-thread-id="thread-bg"]');
    await waitFor(() => expect(backgroundCard()).not.toBeNull());
    expect(backgroundCard()?.querySelector("[data-running-marker]")).toBeNull();

    act(() => {
      client.emit({
        seq: 101,
        stream_id: "thread:thread-bg",
        event: {
          type: "background_task_updated",
          task: backgroundTaskSummary({
            task_id: "bg-1",
            thread_id: "thread-bg",
            status: "running",
            updated_at: 1_000,
          }),
        },
      });
    });
    await waitFor(() =>
      expect(
        backgroundCard()?.querySelector("[data-running-marker]"),
      ).not.toBeNull(),
    );
    await settle();

    const composerRenders = renderCounts.composer;
    act(() => {
      client.emit({
        seq: 102,
        stream_id: "thread:thread-bg",
        event: {
          type: "background_task_updated",
          task: backgroundTaskSummary({
            task_id: "bg-1",
            thread_id: "thread-bg",
            status: "running",
            output_preview: "step 2",
            updated_at: 2_000,
          }),
        },
      });
    });
    await waitFor(() => {
      const tasks =
        client.store.getState().hosts[client.hostId]?.backgroundTasksByThread[
          "thread-bg"
        ] ?? [];
      expect(tasks.find((task) => task.task_id === "bg-1")?.updated_at).toBe(
        2_000,
      );
    });
    await settle();

    expect(renderCounts.composer).toBe(composerRenders);
    expect(
      backgroundCard()?.querySelector("[data-running-marker]"),
    ).not.toBeNull();
  });
});
