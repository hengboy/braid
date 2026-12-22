import { HttpError } from "@braid/client-runtime";
import type { Project, Thread, ThreadSearchResult } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ThreadSearchDialog } from "../features/thread/ThreadSearchDialog";
import type { ThreadSearchHostSource } from "../features/thread/useThreadSearch";

function project(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-a",
    workspace_id: "ws-1",
    title: "Alpha thread",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 10,
    archived_at: null,
    ...overrides,
  };
}

function searchResult(
  threadId: string,
  projectId: string,
  title: string,
  updatedAt = 20,
): ThreadSearchResult {
  return {
    thread_id: threadId,
    project_id: projectId,
    title,
    match_kind: "title",
    archived_at: null,
    updated_at: updatedAt,
  };
}

function hostSource(
  hostId: string,
  hostLabel: string,
  overrides: Partial<Omit<ThreadSearchHostSource, "hostId" | "hostLabel">> = {},
): ThreadSearchHostSource {
  return {
    hostId,
    hostLabel,
    http: {
      searchThreads: vi.fn(async () => ({
        results: [] as ThreadSearchResult[],
      })),
    },
    loadedThreads: [],
    projects: [project(`${hostId}-project`, `${hostLabel} project`)],
    ...overrides,
  };
}

function renderDialog({
  hostSources,
  onSelect = vi.fn(),
  onOpenChange = vi.fn(),
}: {
  hostSources?: ThreadSearchHostSource[];
  onSelect?: (result: ThreadSearchResult, hostId?: string) => void;
  onOpenChange?: (open: boolean) => void;
} = {}) {
  render(
    <ThreadSearchDialog
      open
      onOpenChange={onOpenChange}
      http={{}}
      loadedThreads={[]}
      projects={[]}
      hostSources={hostSources}
      onSelect={onSelect}
    />,
  );
  return { onSelect, onOpenChange };
}

function searchInput(): HTMLElement {
  return screen.getByRole("searchbox", { name: "Search threads" });
}

function resultList(): HTMLElement {
  return screen.getByRole("listbox", { name: "Search results" });
}

async function expectRows(count: number): Promise<HTMLElement[]> {
  const list = resultList();
  await waitFor(() =>
    expect(within(list).getAllByRole("option")).toHaveLength(count),
  );
  return within(list).getAllByRole("option");
}

describe("multi-host thread search dialog", () => {
  it("merges results from every host in source order with host and project labels", async () => {
    const searchA = vi.fn(async () => ({
      results: [searchResult("thread-a", "proj-a", "Alpha hit")],
    }));
    const searchB = vi.fn(async () => ({
      results: [searchResult("thread-b", "proj-b", "Beta hit")],
    }));
    const hostA = hostSource("host-a", "Host A", {
      http: { searchThreads: searchA },
      projects: [project("proj-a", "Alpha Project")],
    });
    const hostB = hostSource("host-b", "Host B", {
      http: { searchThreads: searchB },
      projects: [project("proj-b", "Beta Project")],
      projectIds: ["proj-b"],
    });

    renderDialog({ hostSources: [hostA, hostB] });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(2);

    expect(rows[0]).toHaveAttribute("data-thread-id", "thread-a");
    expect(rows[0]).toHaveAttribute("data-host-id", "host-a");
    expect(rows[0]).toHaveTextContent("Alpha hit");
    expect(rows[0]).toHaveTextContent("Alpha Project");
    expect(rows[0]).toHaveTextContent("Host A");
    expect(rows[1]).toHaveAttribute("data-thread-id", "thread-b");
    expect(rows[1]).toHaveAttribute("data-host-id", "host-b");
    expect(rows[1]).toHaveTextContent("Beta hit");
    expect(rows[1]).toHaveTextContent("Beta Project");
    expect(rows[1]).toHaveTextContent("Host B");

    expect(searchA).toHaveBeenCalledWith("quasar", undefined, 50);
    expect(searchB).toHaveBeenCalledWith("quasar", ["proj-b"], 50);
  });

  it("selects a remote host row and passes its host id to onSelect", async () => {
    const hostA = hostSource("host-a", "Host A", {
      http: {
        searchThreads: vi.fn(async () => ({
          results: [searchResult("thread-a", "host-a-project", "Alpha hit")],
        })),
      },
    });
    const hostB = hostSource("host-b", "Host B", {
      http: {
        searchThreads: vi.fn(async () => ({
          results: [searchResult("thread-b", "host-b-project", "Beta hit")],
        })),
      },
    });
    const { onSelect, onOpenChange } = renderDialog({
      hostSources: [hostA, hostB],
    });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(2);

    fireEvent.click(rows[1] as HTMLElement);

    expect(onOpenChange).toHaveBeenCalledWith(false);
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect).toHaveBeenCalledWith(
      expect.objectContaining({
        thread_id: "thread-b",
        hostId: "host-b",
        hostLabel: "Host B",
      }),
      "host-b",
    );
  });

  it("falls back to local title matches per host on 404 or a missing route", async () => {
    const hostA = hostSource("host-a", "Host A", {
      http: {},
      loadedThreads: [
        thread({
          thread_id: "local-a",
          project_id: "host-a-project",
          title: "Quasar local A",
        }),
      ],
    });
    const hostB = hostSource("host-b", "Host B", {
      http: {
        searchThreads: vi.fn(async () => {
          throw new HttpError(404);
        }),
      },
      loadedThreads: [
        thread({
          thread_id: "local-b",
          project_id: "host-b-project",
          title: "Quasar local B",
        }),
      ],
    });

    renderDialog({ hostSources: [hostA, hostB] });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(2);

    expect(rows[0]).toHaveAttribute("data-thread-id", "local-a");
    expect(rows[0]).toHaveAttribute("data-match-kind", "title");
    expect(rows[0]).toHaveTextContent("Host A");
    expect(rows[1]).toHaveAttribute("data-thread-id", "local-b");
    expect(rows[1]).toHaveAttribute("data-match-kind", "title");
    expect(rows[1]).toHaveTextContent("Host B");
  });

  it("drops a rejecting host while keeping the successful host's rows", async () => {
    const hostA = hostSource("host-a", "Host A", {
      http: {
        searchThreads: vi.fn(async () => {
          throw new Error("boom");
        }),
      },
    });
    const hostB = hostSource("host-b", "Host B", {
      http: {
        searchThreads: vi.fn(async () => ({
          results: [searchResult("thread-b", "host-b-project", "Beta hit")],
        })),
      },
    });

    renderDialog({ hostSources: [hostA, hostB] });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(1);

    expect(rows[0]).toHaveAttribute("data-thread-id", "thread-b");
    expect(rows[0]).toHaveTextContent("Host B");
    expect(
      screen.queryByText("Search is unavailable on this host."),
    ).toBeNull();
  });

  it("reports an error only when every host fails", async () => {
    const rejecting = () => ({
      searchThreads: vi.fn(async () => {
        throw new Error("boom");
      }),
    });
    renderDialog({
      hostSources: [
        hostSource("host-a", "Host A", { http: rejecting() }),
        hostSource("host-b", "Host B", { http: rejecting() }),
      ],
    });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });

    const list = resultList();
    await waitFor(() =>
      expect(
        within(list).getByText("Search is unavailable on this host."),
      ).toBeInTheDocument(),
    );
    expect(within(list).queryAllByRole("option")).toHaveLength(0);
  });

  it("ignores a stale multi-host answer after a newer query settles", async () => {
    let resolveSlow:
      | ((value: { results: ThreadSearchResult[] }) => void)
      | null = null;
    const searchA = vi.fn(
      async (query: string, _projectIds?: string[], _limit?: number) => {
        if (query === "slow") {
          return new Promise<{ results: ThreadSearchResult[] }>((resolve) => {
            resolveSlow = resolve;
          });
        }
        return {
          results: [searchResult("fast-a", "host-a-project", "Fast A")],
        };
      },
    );
    const hostA = hostSource("host-a", "Host A", {
      http: { searchThreads: searchA },
    });
    const hostB = hostSource("host-b", "Host B", {
      http: {
        searchThreads: vi.fn(async () => ({ results: [] })),
      },
    });

    renderDialog({ hostSources: [hostA, hostB] });
    fireEvent.change(searchInput(), { target: { value: "slow" } });
    await waitFor(() =>
      expect(searchA).toHaveBeenCalledWith("slow", undefined, 50),
    );

    fireEvent.change(searchInput(), { target: { value: "fast" } });
    await waitFor(() => expect(screen.getByText("Fast A")).toBeInTheDocument());
    expect(resolveSlow).not.toBeNull();

    await act(async () => {
      resolveSlow?.({
        results: [searchResult("slow-a", "host-a-project", "Slow A")],
      });
    });

    await waitFor(() => expect(screen.queryByText("Slow A")).toBeNull());
    expect(screen.getByText("Fast A")).toBeInTheDocument();
  });

  it("merges recent conversations across hosts by updated time without duplicates per host", () => {
    const hostA = hostSource("host-a", "Host A", {
      loadedThreads: [
        thread({
          thread_id: "a-old",
          project_id: "host-a-project",
          title: "A old",
          updated_at: 50,
        }),
        thread({
          thread_id: "same",
          project_id: "host-a-project",
          title: "A same",
          updated_at: 90,
        }),
        thread({
          thread_id: "same",
          project_id: "host-a-project",
          title: "A same duplicate",
          updated_at: 95,
        }),
        thread({
          thread_id: "a-archived",
          project_id: "host-a-project",
          title: "A archived",
          updated_at: 999,
          archived_at: 5,
        }),
      ],
    });
    const hostB = hostSource("host-b", "Host B", {
      loadedThreads: [
        thread({
          thread_id: "same",
          project_id: "host-b-project",
          title: "B same",
          updated_at: 110,
        }),
        thread({
          thread_id: "b-mid",
          project_id: "host-b-project",
          title: "B mid",
          updated_at: 70,
        }),
      ],
    });

    renderDialog({ hostSources: [hostA, hostB] });
    const list = screen.getByRole("listbox", {
      name: "Recent conversations",
    });
    const rows = within(list).getAllByRole("option");

    expect(rows).toHaveLength(4);
    expect(rows.map((row) => row.getAttribute("data-thread-id"))).toEqual([
      "same",
      "same",
      "b-mid",
      "a-old",
    ]);
    expect(rows[0]).toHaveTextContent("B same");
    expect(rows[0]).toHaveTextContent("Host B");
    expect(rows[1]).toHaveTextContent("A same");
    expect(rows[1]).toHaveTextContent("Host A");
    expect(rows[2]).toHaveTextContent("B mid");
    expect(rows[3]).toHaveTextContent("A old");
    expect(screen.queryByText("A archived")).toBeNull();
    expect(screen.queryByText("A same duplicate")).toBeNull();
    expect(hostA.http.searchThreads).not.toHaveBeenCalled();
    expect(hostB.http.searchThreads).not.toHaveBeenCalled();
  });

  it("caps merged route results at the global limit in source order", async () => {
    const hostA = hostSource("host-a", "Host A", {
      http: {
        searchThreads: vi.fn(async () => ({
          results: Array.from({ length: 40 }, (_, index) =>
            searchResult(`a-${index}`, "host-a-project", `A ${index}`),
          ),
        })),
      },
    });
    const hostB = hostSource("host-b", "Host B", {
      http: {
        searchThreads: vi.fn(async () => ({
          results: Array.from({ length: 40 }, (_, index) =>
            searchResult(`b-${index}`, "host-b-project", `B ${index}`),
          ),
        })),
      },
    });

    renderDialog({ hostSources: [hostA, hostB] });
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(50);

    expect(rows[0]).toHaveAttribute("data-thread-id", "a-0");
    expect(rows[39]).toHaveAttribute("data-thread-id", "a-39");
    expect(rows[40]).toHaveAttribute("data-thread-id", "b-0");
    expect(rows[49]).toHaveAttribute("data-thread-id", "b-9");
  });

  it("keeps multi-host mode with zero connected hosts off the legacy search path", async () => {
    const legacySearch = vi.fn(async () => ({
      results: [searchResult("legacy-thread", "proj-a", "Legacy hit")],
    }));
    render(
      <ThreadSearchDialog
        open
        onOpenChange={vi.fn()}
        http={{ searchThreads: legacySearch }}
        loadedThreads={[
          thread({
            thread_id: "cached-thread",
            project_id: "proj-a",
            title: "Cached local",
          }),
        ]}
        projects={[project("proj-a", "Alpha")]}
        hostSources={[]}
        onSelect={vi.fn()}
      />,
    );

    const recentList = screen.getByRole("listbox", {
      name: "Recent conversations",
    });
    expect(within(recentList).queryAllByRole("option")).toHaveLength(0);
    expect(
      within(recentList).getByText("No conversations yet."),
    ).toBeInTheDocument();

    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const resultsList = resultList();
    await waitFor(() =>
      expect(
        within(resultsList).getByText("No matching threads."),
      ).toBeInTheDocument(),
    );
    expect(within(resultsList).queryAllByRole("option")).toHaveLength(0);
    expect(legacySearch).not.toHaveBeenCalled();
  });

  it("keeps the legacy single-host path and one-argument selection intact", async () => {
    const onSelect = vi.fn();
    render(
      <ThreadSearchDialog
        open
        onOpenChange={vi.fn()}
        http={{
          searchThreads: vi.fn(async () => ({
            results: [searchResult("legacy-thread", "proj-a", "Legacy hit")],
          })),
        }}
        loadedThreads={[]}
        projects={[project("proj-a", "Alpha")]}
        onSelect={onSelect}
      />,
    );
    fireEvent.change(searchInput(), { target: { value: "quasar" } });
    const rows = await expectRows(1);

    expect(rows[0]).toHaveAttribute("data-thread-id", "legacy-thread");
    expect(rows[0]).not.toHaveAttribute("data-host-id");
    expect(rows[0]).toHaveTextContent("Alpha");
    expect(rows[0]).not.toHaveTextContent("Host");

    fireEvent.click(rows[0] as HTMLElement);
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect.mock.calls[0]).toHaveLength(1);
    expect(onSelect.mock.calls[0]?.[0]).toMatchObject({
      thread_id: "legacy-thread",
    });
  });
});
