import { act, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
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
      "Ask anything, @ to mention, / for actions",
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
});
