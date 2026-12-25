import { threadKeys } from "@braid/client-runtime";
import type { HostDescriptor, Project, Thread } from "@braid/protocol-ts";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useRef } from "react";
import type { HostSwitcherHost } from "../features/hosts";
import { getPlatform, platformMode } from "../platform";
import {
  buildTrayMenuModel,
  MAX_TRAY_THREADS,
  trayMenuSignature,
} from "./tray-menu";

type TrayClient = {
  hostId: string;
  http: {
    listRecentThreads?: (limit: number) => Promise<Thread[]>;
  };
};

type TrayManager = {
  activeHostId?: () => string | undefined;
};

/**
 * Publishes the native tray menu for the active host. The model carries only
 * labels, ids and counts, so the shell never sees endpoints or credentials; a
 * missing bridge or a failed invoke leaves the current menu in place.
 */
export function useTrayMenu(input: {
  client: TrayClient;
  manager?: TrayManager;
  managedHosts: HostSwitcherHost[];
  descriptor?: HostDescriptor;
  projects: Project[];
  projectsData: Project[] | undefined;
  projectsPending: boolean;
  totalPendingApprovals: number;
}): void {
  const {
    client,
    descriptor,
    managedHosts,
    manager,
    projects,
    projectsData,
    projectsPending,
    totalPendingApprovals,
  } = input;

  // The tray status menu lists recent work across every project. Browser mode
  // has no tray, and a peer that predates the route reads as an empty section
  // instead of an error, so the read never surfaces a banner.
  const recentThreadsEnabled =
    platformMode === "desktop" && Boolean(client.http.listRecentThreads);
  const recentThreadsQuery = useQuery({
    queryKey: threadKeys.recent(client.hostId, MAX_TRAY_THREADS).queryKey,
    queryFn: async () => {
      try {
        return (await client.http.listRecentThreads?.(MAX_TRAY_THREADS)) ?? [];
      } catch {
        return [] as Thread[];
      }
    },
    enabled: recentThreadsEnabled,
  });

  // The tray model carries only labels, ids and counts; the shell owns the
  // native menu and never sees endpoints or credentials.
  const trayModel = useMemo(() => {
    const activeHostId = manager?.activeHostId?.() ?? client.hostId;
    const hosts =
      managedHosts.length > 0
        ? managedHosts.map((row) => ({
            hostId: row.hostId,
            displayName: row.displayName,
            active: row.hostId === activeHostId,
            // A peer whose credential exchange failed stays listed but cannot
            // be entered from the menu.
            enabled: row.enabled && !row.credentialError,
            pendingApprovals: row.pendingApprovals,
          }))
        : [
            {
              hostId: client.hostId,
              displayName: descriptor?.display_name ?? client.hostId,
              active: true,
              enabled: true,
              pendingApprovals: totalPendingApprovals,
            },
          ];
    const projectNames = new Map(
      (projects.length > 0 ? projects : (projectsData ?? [])).map(
        (project) => [project.project_id, project.name] as const,
      ),
    );
    const recentThreads = (recentThreadsQuery.data ?? []).map((thread) => ({
      hostId: client.hostId,
      projectId: thread.project_id,
      threadId: thread.thread_id,
      title: thread.title,
      projectName: projectNames.get(thread.project_id) ?? "",
    }));
    return buildTrayMenuModel({
      hosts,
      totalPendingApprovals,
      recentThreads,
    });
  }, [
    client.hostId,
    descriptor?.display_name,
    managedHosts,
    manager,
    projects,
    projectsData,
    recentThreadsQuery.data,
    totalPendingApprovals,
  ]);

  // Publication is driven by state alone, so it keeps flowing while the window
  // is hidden. The menu is rebuilt only when a material field changed, and a
  // missing bridge or a failed invoke leaves the current menu in place.
  const lastTraySignature = useRef<string | null>(null);
  const trayReady =
    projectsPending === false &&
    (!recentThreadsEnabled || recentThreadsQuery.isPending === false);
  useEffect(() => {
    if (platformMode !== "desktop" || !trayReady) {
      return;
    }
    const signature = trayMenuSignature(trayModel);
    if (signature === lastTraySignature.current) {
      return;
    }
    lastTraySignature.current = signature;
    void getPlatform()
      .then((platform) => platform.updateTrayMenu(trayModel))
      .catch(() => {
        // A missing desktop bridge leaves the menu untouched.
      });
  }, [trayModel, trayReady]);
}
