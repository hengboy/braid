import { createBraidStore } from "@braid/client-runtime";
import type { Project, Thread } from "@braid/protocol-ts";
import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useThreadNavigation } from "../app/use-thread-navigation";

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

function thread(
  threadId: string,
  projectId: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    thread_id: threadId,
    project_id: projectId,
    workspace_id: `ws-${threadId}`,
    title: threadId,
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
    updated_at: 1,
    archived_at: null,
    pinned_at: null,
    ...overrides,
  };
}

describe("useThreadNavigation pending jump", () => {
  it("resolves a remote archived thread jump and clears pendingJump", async () => {
    const store = createBraidStore();
    const markSeen = vi.fn();
    const revealProject = vi.fn();
    const activeProject = project("proj-1", "Alpha");
    const activeThread = thread("active-thread", "proj-1");
    const archivedThread = thread("archived-thread", "proj-1", {
      archived_at: 10,
    });
    const base = {
      markSeen,
      revealProject,
      leaveToolPage: vi.fn(),
      manager: { selectHost: vi.fn() },
    };
    type Props = {
      hostId: string;
      threads: Thread[];
      knownThreadRows: Thread[];
      knownProjects: Project[];
    };
    const { result, rerender } = renderHook(
      ({ hostId, threads, knownThreadRows, knownProjects }: Props) =>
        useThreadNavigation({
          ...base,
          client: { hostId, store },
          threads,
          knownThreadRows,
          knownProjects,
        }),
      {
        initialProps: {
          hostId: "host-a",
          threads: [] as Thread[],
          knownThreadRows: [] as Thread[],
          knownProjects: [] as Project[],
        } satisfies Props,
      },
    );

    act(() => {
      result.current.setPendingJump({
        hostId: "host-b",
        threadId: "archived-thread",
        workspaceId: null,
        projectId: "proj-1",
      });
    });
    expect(result.current.pendingJump?.threadId).toBe("archived-thread");

    rerender({
      hostId: "host-b",
      threads: [activeThread],
      knownThreadRows: [activeThread, archivedThread],
      knownProjects: [activeProject],
    });

    await waitFor(() => expect(result.current.pendingJump).toBeNull());
    expect(result.current.explicitThreadId).toBe("archived-thread");
    expect(markSeen).toHaveBeenCalledWith("host-b", "archived-thread");
    expect(revealProject).toHaveBeenCalledWith("proj-1");
  });

  it("lets an explicit selection of another project's thread supersede an unresolved jump", async () => {
    const store = createBraidStore();
    const base = {
      markSeen: vi.fn(),
      revealProject: vi.fn(),
      leaveToolPage: vi.fn(),
    };
    const alphaProject = project("proj-1", "Alpha");
    const betaProject = project("proj-2", "Beta");
    const alphaThread = thread("alpha-thread", "proj-1");
    const betaThread = thread("beta-thread", "proj-2");
    const { result } = renderHook(() =>
      useThreadNavigation({
        ...base,
        client: { hostId: "host-a", store },
        threads: [alphaThread, betaThread],
        knownThreadRows: [alphaThread, betaThread],
        knownProjects: [alphaProject, betaProject],
      }),
    );

    act(() => {
      result.current.setPendingJump({
        hostId: "host-a",
        threadId: "missing-synthetic-thread",
        workspaceId: null,
        projectId: "proj-1",
      });
    });
    expect(result.current.pendingJump?.threadId).toBe(
      "missing-synthetic-thread",
    );

    act(() => {
      result.current.selectThread("beta-thread", "proj-2");
    });

    await waitFor(() =>
      expect(result.current.selectedThreadId).toBe("beta-thread"),
    );
    expect(result.current.selectedProjectId).toBe("proj-2");
    expect(result.current.pendingJump).toBeNull();
  });
});
