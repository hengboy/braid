import { describe, expect, it } from "vitest";
import {
  buildTrayMenuModel,
  MAX_TRAY_HOSTS,
  MAX_TRAY_LABEL_CHARS,
  MAX_TRAY_THREADS,
  planTrayAction,
  trayMenuSignature,
} from "../app/tray-menu";
import type {
  TrayAction,
  TrayHostEntry,
  TrayMenuModel,
  TrayThreadEntry,
} from "../platform";

function host(hostId: string, displayName = hostId): TrayHostEntry {
  return {
    hostId,
    displayName,
    active: false,
    enabled: true,
    pendingApprovals: 0,
  };
}

function thread(
  threadId: string,
  title = threadId,
  projectName = "Project",
): TrayThreadEntry {
  return { hostId: "hostA", projectId: "p1", threadId, title, projectName };
}

describe("tray menu model", () => {
  // REQ-003/AC-003, REQ-008/AC-008: entries are clamped in input order.
  it("builder_clamps_hosts_threads_and_preserves_totals", () => {
    const hosts = Array.from({ length: 15 }, (_, i) => host(`host-${i}`));
    const threads = Array.from({ length: 10 }, (_, i) => thread(`thread-${i}`));
    const model = buildTrayMenuModel({
      hosts,
      totalPendingApprovals: 5,
      recentThreads: threads,
    });

    expect(MAX_TRAY_HOSTS).toBe(12);
    expect(MAX_TRAY_THREADS).toBe(8);
    expect(model.hosts.map((entry) => entry.hostId)).toEqual(
      hosts.slice(0, 12).map((entry) => entry.hostId),
    );
    expect(model.recentThreads.map((entry) => entry.threadId)).toEqual(
      threads.slice(0, 8).map((entry) => entry.threadId),
    );
    expect(model.totalPendingApprovals).toBe(5);
  });

  // REQ-008/AC-008: labels are bounded by Unicode code points, not UTF-16 units.
  it("builder_truncates_long_labels_and_keeps_exact_length_labels", () => {
    const longTitle = "🙂".repeat(200);
    const long = buildTrayMenuModel({
      hosts: [host("hostA", "🙂".repeat(200))],
      totalPendingApprovals: 0,
      recentThreads: [thread("t1", longTitle, "🙂".repeat(200))],
    });
    expect(MAX_TRAY_LABEL_CHARS).toBe(60);
    expect(long.hosts[0]?.displayName).toBe(`${"🙂".repeat(59)}…`);
    expect(long.recentThreads[0]?.title).toBe(`${"🙂".repeat(59)}…`);
    expect(long.recentThreads[0]?.projectName).toBe(`${"🙂".repeat(59)}…`);
    for (const label of [
      long.hosts[0]?.displayName,
      long.recentThreads[0]?.title,
      long.recentThreads[0]?.projectName,
    ]) {
      expect(Array.from(label ?? "").length).toBeLessThanOrEqual(60);
      expect(label?.endsWith("…")).toBe(true);
    }

    const exact = "x".repeat(60);
    const boundary = buildTrayMenuModel({
      hosts: [host("hostA", exact)],
      totalPendingApprovals: 0,
      recentThreads: [thread("t1", exact, exact)],
    });
    expect(boundary.hosts[0]?.displayName).toBe(exact);
    expect(boundary.recentThreads[0]?.title).toBe(exact);
    expect(boundary.recentThreads[0]?.projectName).toBe(exact);
  });

  // REQ-008/AC-008: only declared, credential-free fields cross the bridge.
  it("builder_drops_unknown_credential_fields", () => {
    const dirtyHost = {
      ...host("hostA"),
      sessionToken: "device-secret",
      base_url: "https://peer.example",
      ws_url: "wss://peer.example",
    } as unknown as TrayHostEntry;
    const dirtyThread = {
      ...thread("t1"),
      sessionToken: "peer-secret",
      base_url: "https://peer.example",
      ws_url: "wss://peer.example",
    } as unknown as TrayThreadEntry;
    const model = buildTrayMenuModel({
      hosts: [dirtyHost],
      totalPendingApprovals: 1,
      recentThreads: [dirtyThread],
    });
    const serialized = JSON.stringify(model);
    for (const token of [
      "sessionToken",
      "base_url",
      "ws_url",
      "device-secret",
      "peer-secret",
      "peer.example",
    ]) {
      expect(serialized).not.toContain(token);
    }
    expect(Object.keys(model.hosts[0] ?? {}).sort()).toEqual(
      ["active", "displayName", "enabled", "hostId", "pendingApprovals"].sort(),
    );
    expect(Object.keys(model.recentThreads[0] ?? {}).sort()).toEqual(
      ["hostId", "projectId", "projectName", "threadId", "title"].sort(),
    );
  });
});

describe("tray action planner", () => {
  // REQ-004/AC-004, REQ-005/AC-005, REQ-006/AC-006, REQ-007/AC-007.
  it("planner_maps_every_routable_action_to_its_intent", () => {
    const cases: Array<{ action: TrayAction; expected: unknown }> = [
      { action: { kind: "approvals_open" }, expected: { kind: "open_inbox" } },
      {
        action: { kind: "approvals_host", hostId: "hostB" },
        expected: { kind: "open_host_inbox", hostId: "hostB" },
      },
      {
        action: { kind: "host", hostId: "hostB" },
        expected: { kind: "select_host", hostId: "hostB" },
      },
      { action: { kind: "add_host" }, expected: { kind: "add_host" } },
      {
        action: {
          kind: "thread",
          hostId: "hostB",
          projectId: "p2",
          threadId: "t2",
        },
        expected: {
          kind: "open_thread",
          hostId: "hostB",
          projectId: "p2",
          threadId: "t2",
        },
      },
      { action: { kind: "settings" }, expected: { kind: "open_settings" } },
    ];
    for (const { action, expected } of cases) {
      expect(planTrayAction(action), action.kind).toEqual(expected);
    }

    const inbox = planTrayAction({ kind: "approvals_open" });
    expect(inbox).toEqual({ kind: "open_inbox" });
    expect(inbox).not.toHaveProperty("hostId");
  });

  // REQ-007/AC-007, REQ-008/AC-008: native and unknown kinds are not routed.
  it("planner_ignores_native_and_unknown_actions", () => {
    for (const action of [
      { kind: "open" },
      { kind: "about" },
      { kind: "quit" },
    ] as TrayAction[]) {
      expect(planTrayAction(action), action.kind).toBeNull();
    }
    expect(
      planTrayAction({ kind: "not-a-tray-action" } as unknown as TrayAction),
    ).toBeNull();
  });
});

describe("tray menu signature", () => {
  it("signature_is_stable_and_changes_with_material_state", () => {
    const input = {
      hosts: [host("hostA")],
      totalPendingApprovals: 2,
      recentThreads: [thread("t1", "Recent title")],
    };
    const first = buildTrayMenuModel(input);
    const same: TrayMenuModel = buildTrayMenuModel(input);
    expect(typeof trayMenuSignature(first)).toBe("string");
    expect(trayMenuSignature(same)).toBe(trayMenuSignature(first));

    const pending: TrayMenuModel = {
      ...first,
      totalPendingApprovals: first.totalPendingApprovals + 1,
    };
    expect(trayMenuSignature(pending)).not.toBe(trayMenuSignature(first));

    const recentThread = first.recentThreads[0];
    if (!recentThread)
      throw new Error("missing recent thread for signature test");
    const titled: TrayMenuModel = {
      ...first,
      recentThreads: [{ ...recentThread, title: "Different title" }],
    };
    expect(trayMenuSignature(titled)).not.toBe(trayMenuSignature(first));
  });
});
