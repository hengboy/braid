import { describe, expect, it } from "vitest";
import {
  aboutText,
  actionForMenuId,
  actionRevealsWindow,
  boundedTrayMenuModel,
  dockBadgeCount,
  MAX_TRAY_HOSTS,
  MAX_TRAY_LABEL_CHARS,
  MAX_TRAY_THREADS,
  type MenuEntry,
  menuSignature,
  menuSpec,
  parseTrayMenuModel,
  trayBadge,
  trayBadgeText,
} from "../tray-menu";
import type { TrayMenuModel } from "../types";

function model(overrides: Partial<TrayMenuModel> = {}): TrayMenuModel {
  return {
    totalPendingApprovals: 2,
    hosts: [
      {
        hostId: "macbook",
        displayName: "MacBook",
        active: true,
        enabled: true,
        pendingApprovals: 1,
      },
      {
        hostId: "studio",
        displayName: "Studio",
        active: false,
        enabled: true,
        pendingApprovals: 1,
      },
      {
        hostId: "legacy",
        displayName: "Legacy",
        active: false,
        enabled: false,
        pendingApprovals: 0,
      },
    ],
    recentThreads: [
      {
        hostId: "macbook",
        projectId: "project-1",
        threadId: "thread-1",
        title: "Fix the tray menu",
        projectName: "Braid",
      },
      {
        hostId: "studio",
        projectId: "project-2",
        threadId: "thread-2",
        title: "Review the pull request",
        projectName: "API",
      },
    ],
    ...overrides,
  };
}

describe("tray menu model", () => {
  it("clamps hosts, threads and labels while ignoring unknown fields", () => {
    const long = "x".repeat(200);
    const raw = {
      totalPendingApprovals: 42,
      sessionToken: "credential-that-must-be-ignored",
      hosts: Array.from({ length: 15 }, (_, index) => ({
        hostId: `host-${index}`,
        displayName: `${long}-host-${index}`,
        active: index === 0,
        enabled: true,
        pendingApprovals: index,
      })),
      recentThreads: Array.from({ length: 10 }, (_, index) => ({
        hostId: "host-0",
        projectId: `project-${index}`,
        threadId: `thread-${index}`,
        title: index === 0 ? long : `title-${index}`,
        projectName: `name-${index}`,
      })),
    };
    const bounded = boundedTrayMenuModel(parseTrayMenuModel(raw));
    expect(bounded.hosts).toHaveLength(MAX_TRAY_HOSTS);
    expect(bounded.recentThreads).toHaveLength(MAX_TRAY_THREADS);
    expect(bounded.totalPendingApprovals).toBe(42);
    for (const host of bounded.hosts) {
      expect(Array.from(host.displayName).length).toBeLessThanOrEqual(
        MAX_TRAY_LABEL_CHARS,
      );
    }
    expect(bounded.hosts[0].displayName.endsWith("…")).toBe(true);
    const title = bounded.recentThreads[0].title;
    expect(Array.from(title)).toHaveLength(MAX_TRAY_LABEL_CHARS);
    expect(title.endsWith("…")).toBe(true);
    expect(title.slice(0, -1)).toBe(long.slice(0, MAX_TRAY_LABEL_CHARS - 1));
  });

  it("names every v1 action and host/thread row", () => {
    const spec = menuSpec(model());
    expect(spec.header).toBe("MacBook");
    expect(
      spec.entries.map((entry) =>
        entry.kind === "separator"
          ? "separator"
          : entry.kind === "submenu"
            ? `submenu:${entry.label}`
            : `item:${entry.label}`,
      ),
    ).toEqual([
      "item:MacBook",
      "item:Open Braid",
      "submenu:Hosts",
      "submenu:Recent Threads",
      "item:Settings…",
      "item:About Braid",
      "separator",
      "item:Quit Braid",
    ]);
    const header = spec.entries[0] as Extract<MenuEntry, { kind: "item" }>;
    expect(header.id).toBe("header");
    expect(header.enabled).toBe(false);

    const hosts = spec.entries[2] as Extract<MenuEntry, { kind: "submenu" }>;
    expect(hosts.entries).toHaveLength(5);
    expect(hosts.entries[0]).toEqual({
      kind: "check",
      id: "host:macbook",
      label: "MacBook",
      enabled: true,
      checked: true,
    });
    expect(hosts.entries[2]).toEqual({
      kind: "check",
      id: "host:legacy",
      label: "Legacy",
      enabled: false,
      checked: false,
    });
    expect(hosts.entries[3]).toEqual({ kind: "separator" });
    expect(hosts.entries[4]).toMatchObject({
      kind: "item",
      id: "hosts:add",
      label: "Add Remote Host…",
      enabled: true,
    });

    const threads = spec.entries[3] as Extract<MenuEntry, { kind: "submenu" }>;
    expect(threads.entries[0]).toMatchObject({
      kind: "item",
      id: "thread:macbook:project-1:thread-1",
      label: "Braid — Fix the tray menu",
    });
    expect(threads.entries[1]).toMatchObject({
      id: "thread:studio:project-2:thread-2",
      label: "API — Review the pull request",
    });
  });

  it("keeps empty state well formed", () => {
    const spec = menuSpec({
      hosts: [],
      recentThreads: [],
      totalPendingApprovals: 0,
    });
    expect(spec.header).toBe("Braid");
    const hosts = spec.entries[2] as Extract<MenuEntry, { kind: "submenu" }>;
    expect(hosts.entries).toEqual([
      { kind: "separator" },
      {
        kind: "item",
        id: "hosts:add",
        label: "Add Remote Host…",
        enabled: true,
      },
    ]);
    const threads = spec.entries[3] as Extract<MenuEntry, { kind: "submenu" }>;
    expect(threads.entries).toEqual([
      {
        kind: "item",
        id: "recent:none",
        label: "No recent threads",
        enabled: false,
      },
    ]);
  });

  it("round-trips known action ids and ignores unknown/stale ids", () => {
    expect(actionForMenuId("open")).toEqual({ kind: "open" });
    expect(actionForMenuId("host:host-1")).toEqual({
      kind: "host",
      hostId: "host-1",
    });
    expect(actionForMenuId("hosts:add")).toEqual({ kind: "add_host" });
    expect(actionForMenuId("thread:host-1:project-2:thread-3")).toEqual({
      kind: "thread",
      hostId: "host-1",
      projectId: "project-2",
      threadId: "thread-3",
    });
    expect(actionForMenuId("settings")).toEqual({ kind: "settings" });
    expect(actionForMenuId("about")).toEqual({ kind: "about" });
    expect(actionForMenuId("quit")).toEqual({ kind: "quit" });
    for (const unknown of [
      "",
      "unknown",
      "header",
      "open:extra",
      "approvals:inbox",
      "approvals:host:host-1",
      "approvals:",
      "approvals:host:",
      "approvals:host:host-1:extra",
      "host:",
      "hosts:",
      "thread:host-1:project-2",
      "thread:host-1:project-2:thread-3:extra",
      "thread::project-2:thread-3",
      "thread:host-1::thread-3",
      "thread:host-1:project-2:",
      "host:bad host",
      "host:bad/host",
      "host:bad.host",
      "host:ünicode",
      "HOST:host-1",
      "quit ",
    ]) {
      expect(actionForMenuId(unknown), unknown).toBeNull();
    }
  });

  it("changes the signature only with material state inside the clamp", () => {
    const base = (
      pending: number,
      enabled: boolean,
      title: string,
      extra: number,
    ) =>
      menuSignature(
        boundedTrayMenuModel(
          model({
            totalPendingApprovals: pending,
            hosts: [
              {
                hostId: "host-1",
                displayName: "MacBook",
                active: true,
                enabled,
                pendingApprovals: pending,
              },
              ...Array.from({ length: extra }, (_, index) => ({
                hostId: `extra-${index}`,
                displayName: `Extra ${index}`,
                active: false,
                enabled: true,
                pendingApprovals: 0,
              })),
            ],
            recentThreads: [
              {
                hostId: "host-1",
                projectId: "project-1",
                threadId: "thread-1",
                title,
                projectName: "Braid",
              },
            ],
          }),
        ),
      );
    const baseline = base(2, true, "Original title", 13);
    expect(base(2, true, "Original title", 13)).toBe(baseline);
    expect(base(3, true, "Original title", 13)).not.toBe(baseline);
    expect(base(2, false, "Original title", 13)).not.toBe(baseline);
    expect(base(2, true, "A different title", 13)).not.toBe(baseline);
    expect(base(2, true, "Original title", 12)).toBe(baseline);
  });

  it("maps badge, dock count and about text", () => {
    expect(trayBadge(null).badge).toBeNull();
    expect(trayBadge(0).badge).toBeNull();
    expect(trayBadge(3)).toEqual({
      badge: "3",
      tooltip: "3 pending approval(s)",
    });
    expect(trayBadge(4_294_967_295).badge).toBe("4294967295");
    expect(trayBadgeText(3)).toBe("3");
    expect(dockBadgeCount(null)).toBeNull();
    expect(dockBadgeCount(0)).toBeNull();
    expect(dockBadgeCount(7)).toBe(7);
    const text = aboutText("0.1.0", 9, "MacBook", "host-abc");
    expect(text).toContain("0.1.0");
    expect(text).toContain("9");
    expect(text).toContain("MacBook");
    expect(text).toContain("host-abc");
  });

  it("reveals the window only for forwarded workbench actions", () => {
    for (const action of [
      { kind: "host" as const, hostId: "peer" },
      { kind: "add_host" as const },
      {
        kind: "thread" as const,
        hostId: "host-1",
        projectId: "project-2",
        threadId: "thread-3",
      },
      { kind: "settings" as const },
    ]) {
      expect(actionRevealsWindow(action)).toBe(true);
    }
    for (const action of [
      { kind: "open" as const },
      { kind: "about" as const },
      { kind: "quit" as const },
    ]) {
      expect(actionRevealsWindow(action)).toBe(false);
    }
  });
});
