import { createBraidStore } from "@braid/client-runtime";
import type {
  SessionAccessScope,
  SessionPathGrant,
  Thread,
} from "@braid/protocol-ts";
import type { QueryClient } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { BraidClient } from "../app/App";
import { useProjectActions } from "../app/use-project-actions";
import type { ComposerDraft } from "../features/thread/Composer";

const createdThread: Thread = {
  thread_id: "thread-new",
  project_id: "proj-1",
  workspace_id: "ws-1",
  title: "New thread",
  status: "idle",
  provider: "codex",
  provider_session_id: null,
  model: "gpt-5",
  reasoning_effort: null,
  permission_mode: "full_access",
  interaction_mode: "normal",
  queue_held: false,
  queued_count: 0,
  last_event_seq: 0,
  updated_at: 1,
};

function draft(overrides: Partial<ComposerDraft> = {}): ComposerDraft {
  return {
    text: "hello",
    provider: "codex",
    model: "gpt-5",
    reasoningEffort: null,
    interactionMode: "normal",
    permissionMode: "full_access",
    dispatchMode: "start_immediately",
    deliveryIntent: "auto",
    attachments: [],
    ...overrides,
  };
}

function grant(
  grantId: string,
  canonicalPath: string,
  accessMode: SessionPathGrant["access_mode"],
): SessionPathGrant {
  return {
    grant_id: grantId,
    canonical_path: canonicalPath,
    is_directory: true,
    access_mode: accessMode,
    scope: "session",
    source: "host_default",
    source_turn_id: null,
    policy_epoch: 1,
    created_at: 1,
    updated_at: 1,
  };
}

function renderActions(
  runCommand: (command: Record<string, unknown>) => Promise<unknown>,
  submit: (
    command: Record<string, unknown>,
  ) => Promise<unknown> = async () => ({}),
) {
  const store = createBraidStore();
  const submitMock = vi.fn(submit);
  const client = {
    hostId: "local-host",
    store,
    submit: submitMock,
    subscribeThread: vi.fn(async () => undefined),
    http: {},
  } as unknown as BraidClient;
  const setCommandError = vi.fn();
  const queryClient = {
    invalidateQueries: vi.fn(async () => undefined),
  } as unknown as QueryClient;
  const { result } = renderHook(() =>
    useProjectActions({
      client,
      queryClient,
      noProjectKey: ["no-project"],
      resolvedComposerDefaults: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: null,
        permissionMode: "full_access",
      },
      newThreadProjectTarget: "proj-1",
      selectedThread: undefined,
      projects: [],
      threadsByProject: {},
      selectThread: vi.fn(),
      revealProject: vi.fn(),
      runCommand,
      setAtHome: vi.fn(),
      setNewThreadProjectId: vi.fn(),
      setExplicitProjectId: vi.fn(),
      setExplicitThreadId: vi.fn(),
      setCommandError,
      setNewProjectOpen: vi.fn(),
    }),
  );
  return { result, setCommandError, submit: submitMock };
}

describe("useProjectActions draft scope sync", () => {
  it("reconciles seeded grants and sends explicit empty capabilities", async () => {
    const currentScope: SessionAccessScope = {
      thread_id: "thread-new",
      workspace_root: "/Users/me/worktree",
      isolation_mode: "strict",
      ssh_agent_access: true,
      capabilities: ["git"],
      policy_epoch: 2,
      grants: [
        grant("g-remove", "/Users/me/remove", "read_only"),
        grant("g-mode", "/Users/me/mode", "read_only"),
        grant("g-keep", "/Users/me/keep", "read_write"),
      ],
    };
    const commands: Record<string, unknown>[] = [];
    const runCommand = vi.fn(async (command: Record<string, unknown>) => {
      commands.push(command);
      if (command.method === "thread_create") {
        return { ok: true, data: createdThread };
      }
      return { ok: true };
    });
    const submit = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "thread_access_scope_get") {
        return { ok: true, data: currentScope };
      }
      return { ok: true };
    });
    const { result, setCommandError } = renderActions(runCommand, submit);

    let accepted = false;
    await act(async () => {
      accepted = await result.current.startThreadFromDraft(
        "proj-1",
        draft({
          draftPathGrants: [
            {
              path: "/Users/me/mode",
              access_mode: "read_write",
              source: "user_template",
            },
            {
              path: "/Users/me/keep",
              access_mode: "read_write",
              source: "host_default",
            },
            {
              path: "/Users/me/new",
              access_mode: "read_only",
              source: "pre_grant_panel",
            },
          ],
          draftCapabilities: [],
          draftSshAgentAccess: true,
        }),
      );
    });

    expect(accepted).toBe(true);
    expect(setCommandError).not.toHaveBeenCalled();
    expect(submit).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "thread_access_scope_get",
        thread_id: "thread-new",
        command_id: expect.any(String),
      }),
    );
    expect(commands.map((command) => command.method)).toEqual([
      "thread_create",
      "thread_path_grant_revoke",
      "thread_path_grant_update_mode",
      "thread_path_grant_add",
      "thread_isolation_update",
      "message_submit",
    ]);
    expect(commands[1]).toEqual({
      method: "thread_path_grant_revoke",
      thread_id: "thread-new",
      grant_id: "g-remove",
    });
    expect(commands[2]).toEqual({
      method: "thread_path_grant_update_mode",
      thread_id: "thread-new",
      grant_id: "g-mode",
      access_mode: "read_write",
    });
    expect(commands[3]).toEqual({
      method: "thread_path_grant_add",
      thread_id: "thread-new",
      path: "/Users/me/new",
      access_mode: "read_only",
      scope: "session",
      source: "pre_grant_panel",
    });
    expect(commands[4]).toEqual({
      method: "thread_isolation_update",
      thread_id: "thread-new",
      capabilities: [],
    });
  });

  it("skips desired grants covered by the workspace root", async () => {
    const currentScope: SessionAccessScope = {
      thread_id: "thread-new",
      workspace_root: "/Users/me/worktree/",
      isolation_mode: "strict",
      ssh_agent_access: false,
      capabilities: [],
      policy_epoch: 1,
      grants: [],
    };
    const commands: Record<string, unknown>[] = [];
    const runCommand = vi.fn(async (command: Record<string, unknown>) => {
      commands.push(command);
      if (command.method === "thread_create") {
        return { ok: true, data: createdThread };
      }
      return { ok: true };
    });
    const submit = vi.fn(async () => ({ ok: true, data: currentScope }));
    const { result, setCommandError } = renderActions(runCommand, submit);

    let accepted = false;
    await act(async () => {
      accepted = await result.current.startThreadFromDraft(
        "proj-1",
        draft({
          draftPathGrants: [
            {
              path: "/Users/me/worktree",
              access_mode: "read_only",
              source: "host_default",
            },
            {
              path: "/Users/me/worktree/pkg",
              access_mode: "read_write",
              source: "host_default",
            },
            {
              path: "/Users/me/worktree-other",
              access_mode: "read_only",
              source: "host_default",
            },
            {
              path: "/Users/me/outside",
              access_mode: "read_write",
              source: "composer_ref",
            },
          ],
        }),
      );
    });

    expect(accepted).toBe(true);
    expect(setCommandError).not.toHaveBeenCalled();
    const adds = commands.filter(
      (command) => command.method === "thread_path_grant_add",
    );
    expect(adds).toEqual([
      {
        method: "thread_path_grant_add",
        thread_id: "thread-new",
        path: "/Users/me/worktree-other",
        access_mode: "read_only",
        scope: "session",
        source: "host_default",
      },
      {
        method: "thread_path_grant_add",
        thread_id: "thread-new",
        path: "/Users/me/outside",
        access_mode: "read_write",
        scope: "session",
        source: "composer_ref",
      },
    ]);
  });

  it("falls back to add-only grants and legacy SSH access when the scope read throws", async () => {
    const commands: Record<string, unknown>[] = [];
    const runCommand = vi.fn(async (command: Record<string, unknown>) => {
      commands.push(command);
      if (command.method === "thread_create") {
        return { ok: true, data: createdThread };
      }
      return { ok: true };
    });
    const submit = vi.fn(async () => {
      throw new Error("unsupported scope read");
    });
    const { result, setCommandError } = renderActions(runCommand, submit);

    let accepted = false;
    await act(async () => {
      accepted = await result.current.startThreadFromDraft(
        "proj-1",
        draft({
          draftPathGrants: [
            {
              path: "/Users/me/new",
              access_mode: "read_write",
              source: "composer_ref",
            },
          ],
          draftSshAgentAccess: true,
        }),
      );
    });

    expect(accepted).toBe(true);
    expect(setCommandError).not.toHaveBeenCalled();
    expect(submit).toHaveBeenCalledTimes(2);
    expect(submit).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "thread_access_scope_get",
        thread_id: "thread-new",
      }),
    );
    expect(commands.map((command) => command.method)).toEqual([
      "thread_create",
      "thread_path_grant_add",
      "thread_isolation_update",
      "message_submit",
    ]);
    expect(commands[1]).toEqual({
      method: "thread_path_grant_add",
      thread_id: "thread-new",
      path: "/Users/me/new",
      access_mode: "read_write",
      scope: "session",
      source: "composer_ref",
    });
    expect(commands[2]).toEqual({
      method: "thread_isolation_update",
      thread_id: "thread-new",
      ssh_agent_access: true,
    });
  });

  it("retries the silent scope read once before reconciling", async () => {
    const currentScope: SessionAccessScope = {
      thread_id: "thread-new",
      workspace_root: "/Users/me/worktree",
      isolation_mode: "strict",
      ssh_agent_access: false,
      capabilities: [],
      policy_epoch: 1,
      grants: [grant("g-seeded", "/Users/me/seeded", "read_only")],
    };
    const commands: Record<string, unknown>[] = [];
    const runCommand = vi.fn(async (command: Record<string, unknown>) => {
      commands.push(command);
      if (command.method === "thread_create") {
        return { ok: true, data: createdThread };
      }
      return { ok: true };
    });
    const submit = vi
      .fn()
      .mockRejectedValueOnce(new Error("transient"))
      .mockResolvedValueOnce({ ok: true, data: currentScope });
    const { result, setCommandError } = renderActions(runCommand, submit);

    let accepted = false;
    await act(async () => {
      accepted = await result.current.startThreadFromDraft(
        "proj-1",
        draft({
          draftPathGrants: [
            {
              path: "/Users/me/seeded",
              access_mode: "read_write",
              source: "host_default",
            },
          ],
        }),
      );
    });

    expect(accepted).toBe(true);
    expect(setCommandError).not.toHaveBeenCalled();
    expect(submit).toHaveBeenCalledTimes(2);
    expect(commands.map((command) => command.method)).toEqual([
      "thread_create",
      "thread_path_grant_update_mode",
      "message_submit",
    ]);
    expect(commands[1]).toEqual({
      method: "thread_path_grant_update_mode",
      thread_id: "thread-new",
      grant_id: "g-seeded",
      access_mode: "read_write",
    });
  });
});
