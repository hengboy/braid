import type { SessionAccessScope, SessionPathGrant } from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  classifyHostAccessDefaultsError,
  extractAccessScopeResult,
  planDraftGrantChanges,
} from "../app/command-results";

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

describe("classifyHostAccessDefaultsError", () => {
  it("does not treat a validation path containing locked as forbidden or conflict", () => {
    expect(
      classifyHostAccessDefaultsError(
        null,
        "validation_failed: default path does not exist: /tmp/locked-notes",
      ),
    ).toEqual({ conflict: false, forbidden: false });
  });

  it("classifies conflict and forbidden messages by anchored prefixes", () => {
    expect(
      classifyHostAccessDefaultsError(
        null,
        "conflict: host access scope defaults conflict: current revision 1",
      ),
    ).toEqual({ conflict: true, forbidden: false });
    expect(
      classifyHostAccessDefaultsError(
        null,
        "forbidden: host access scope defaults are locked",
      ),
    ).toEqual({ conflict: false, forbidden: true });
  });

  it("reads structured codes under data or at the top level", () => {
    expect(
      classifyHostAccessDefaultsError(
        { data: { code: "forbidden" } },
        "host access scope defaults are locked",
      ),
    ).toEqual({ conflict: false, forbidden: true });
    expect(
      classifyHostAccessDefaultsError(
        { code: "conflict" },
        "host access scope defaults conflict",
      ),
    ).toEqual({ conflict: true, forbidden: false });
  });
});

describe("planDraftGrantChanges", () => {
  it("plans removals, mode updates and additions", () => {
    const current = [
      grant("g-remove", "/Users/me/remove", "read_only"),
      grant("g-mode", "/Users/me/mode", "read_only"),
      grant("g-keep", "/Users/me/keep", "read_write"),
    ];
    expect(
      planDraftGrantChanges(current, [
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
      ]),
    ).toEqual({
      revoke: [{ grant_id: "g-remove", canonical_path: "/Users/me/remove" }],
      updateMode: [
        {
          grant_id: "g-mode",
          canonical_path: "/Users/me/mode",
          access_mode: "read_write",
        },
      ],
      add: [
        {
          path: "/Users/me/new",
          access_mode: "read_only",
          source: "pre_grant_panel",
        },
      ],
    });
  });

  it("plans no changes when the desired scope matches current grants", () => {
    expect(
      planDraftGrantChanges(
        [grant("g-keep", "/Users/me/keep", "read_write")],
        [
          {
            path: "/Users/me/keep",
            access_mode: "read_write",
            source: "user_template",
          },
        ],
      ),
    ).toEqual({ revoke: [], updateMode: [], add: [] });
  });
});

describe("extractAccessScopeResult", () => {
  const scope: SessionAccessScope = {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: false,
    capabilities: [],
    policy_epoch: 1,
    grants: [grant("g-1", "/Users/me/data", "read_only")],
  };

  it("reads a bare scope result and one nested under data", () => {
    expect(extractAccessScopeResult(scope)).toEqual(scope);
    expect(extractAccessScopeResult({ data: scope })).toEqual(scope);
  });
});
