import type {
  AllowLocalServerRequest,
  BrowserLocalServerEntry,
  BrowserSpace,
  BrowserVisitEntry,
  ProjectIssues,
  ProjectPullRequests,
  PullRequestState,
} from "@braid/protocol-ts";
import {
  CircleDot,
  GitPullRequest,
  Globe,
  RefreshCw,
  RotateCcw,
  Server,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  type FormEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import {
  formatUnfocusedUrl,
  normalizeBrowserAddress,
} from "../omnibox/BrowserOmnibox";

const TOP_SITES_FETCH_LIMIT = 16;
const TOP_SITES_DISPLAY_LIMIT = 8;
const WORKSPACE_ITEMS_LIMIT = 5;

/** One other human tab offered as a quick link from the new tab page. */
export type BrowserStartPageQuickLink = {
  sessionId: string;
  label: string;
  url: string;
};

type WorkspaceForgeItem = {
  key: string;
  kind: "pr" | "issue";
  number: number;
  title: string;
  url: string;
  state?: PullRequestState;
  labels?: string[];
};

export type BrowserNewTabPageProps = {
  spaceId?: string | null;
  projectId?: string | null;
  apiBaseUrl?: string;
  apiToken?: string;
  onNavigate: (url: string) => void;
  quickLinks: BrowserStartPageQuickLink[];
  onOpenSession: (sessionId: string) => void;
  onListLocalServers?: (spaceId: string) => Promise<BrowserLocalServerEntry[]>;
  onAllowLocalServer?: (
    spaceId: string,
    request: AllowLocalServerRequest,
  ) => Promise<BrowserSpace | undefined>;
  onListVisits?: (
    spaceId: string,
    options?: { query?: string; limit?: number },
  ) => Promise<BrowserVisitEntry[]>;
  onDeleteVisit?: (spaceId: string, visitId: string) => Promise<void>;
  onRestoreVisits?: (
    spaceId: string,
    visits: BrowserVisitEntry[],
  ) => Promise<BrowserVisitEntry[]>;
};

function siteHostname(rawUrl: string): string {
  try {
    return new URL(rawUrl).hostname.replace(/^www\./i, "") || rawUrl;
  } catch {
    return rawUrl;
  }
}

function siteDisplayTitle(visit: BrowserVisitEntry): string {
  const trimmed = visit.title.trim();
  if (trimmed.length > 0 && trimmed.toLowerCase() !== "about:blank") {
    return trimmed;
  }
  return siteHostname(visit.url);
}

function SiteFavicon({ url }: { url?: string | null }) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (url && failedUrl !== url) {
    return (
      <img
        src={url}
        alt=""
        aria-hidden="true"
        className="size-4 shrink-0 rounded-xs object-contain"
        onError={() => setFailedUrl(url)}
      />
    );
  }
  return (
    <Globe
      aria-hidden="true"
      className="size-3.5 shrink-0 text-muted-foreground"
    />
  );
}

async function fetchProjectForgeJson<T>(
  baseUrl: string,
  path: string,
  token?: string,
  signal?: AbortSignal,
): Promise<T | null> {
  if (typeof globalThis.fetch !== "function") {
    return null;
  }
  const headers: Record<string, string> = {
    accept: "application/json",
  };
  if (token) {
    headers.authorization = `Bearer ${token}`;
  }
  try {
    const response = await globalThis.fetch(`${baseUrl}${path}`, {
      method: "GET",
      headers,
      credentials: token ? "omit" : "include",
      signal,
    });
    if (!response.ok) {
      return null;
    }
    return (await response.json()) as T;
  } catch {
    return null;
  }
}

/**
 * Context-aware new tab page shown over the canvas while the active session
 * sits on an empty/about:blank page and no navigation or error is active.
 */
export function BrowserNewTabPage({
  spaceId = null,
  projectId = null,
  apiBaseUrl,
  apiToken,
  onNavigate,
  quickLinks,
  onOpenSession,
  onListLocalServers,
  onAllowLocalServer,
  onListVisits,
  onDeleteVisit,
  onRestoreVisits,
}: BrowserNewTabPageProps) {
  const t = useT();
  const [address, setAddress] = useState("");
  const [localServers, setLocalServers] = useState<BrowserLocalServerEntry[]>(
    [],
  );
  const [serversLoading, setServersLoading] = useState(false);
  const [allowingPort, setAllowingPort] = useState<number | null>(null);
  const [serverError, setServerError] = useState<string | null>(null);
  const [workspaceItems, setWorkspaceItems] = useState<WorkspaceForgeItem[]>(
    [],
  );
  const [visits, setVisits] = useState<BrowserVisitEntry[]>([]);
  const [undoVisit, setUndoVisit] = useState<BrowserVisitEntry | null>(null);
  const [undoBusy, setUndoBusy] = useState(false);

  const serverSeqRef = useRef(0);
  const visitsSeqRef = useRef(0);

  const loadLocalServers = useCallback(
    async (targetSpaceId: string) => {
      if (!onListLocalServers) {
        return;
      }
      const sequence = ++serverSeqRef.current;
      setServersLoading(true);
      setServerError(null);
      try {
        const rows = await onListLocalServers(targetSpaceId);
        if (serverSeqRef.current === sequence) {
          setLocalServers(rows);
        }
      } catch {
        if (serverSeqRef.current === sequence) {
          setLocalServers([]);
        }
      } finally {
        if (serverSeqRef.current === sequence) {
          setServersLoading(false);
        }
      }
    },
    [onListLocalServers],
  );

  useEffect(() => {
    if (!spaceId || !onListLocalServers) {
      setLocalServers([]);
      return;
    }
    void loadLocalServers(spaceId);
  }, [loadLocalServers, onListLocalServers, spaceId]);

  const loadVisits = useCallback(
    async (targetSpaceId: string) => {
      if (!onListVisits) {
        return;
      }
      const sequence = ++visitsSeqRef.current;
      try {
        const rows = await onListVisits(targetSpaceId, {
          limit: TOP_SITES_FETCH_LIMIT,
        });
        if (visitsSeqRef.current === sequence) {
          setVisits(rows);
        }
      } catch {
        if (visitsSeqRef.current === sequence) {
          setVisits([]);
        }
      }
    },
    [onListVisits],
  );

  useEffect(() => {
    if (!spaceId || !onListVisits) {
      setVisits([]);
      return;
    }
    void loadVisits(spaceId);
  }, [loadVisits, onListVisits, spaceId]);

  useEffect(() => {
    const normalizedBase = (apiBaseUrl ?? "").trim().replace(/\/+$/, "");
    if (!projectId || !normalizedBase) {
      setWorkspaceItems([]);
      return;
    }
    const controller = new AbortController();
    let active = true;
    const encodedProjectId = encodeURIComponent(projectId);
    void Promise.all([
      fetchProjectForgeJson<ProjectPullRequests>(
        normalizedBase,
        `/api/projects/${encodedProjectId}/pull-requests`,
        apiToken,
        controller.signal,
      ),
      fetchProjectForgeJson<ProjectIssues>(
        normalizedBase,
        `/api/projects/${encodedProjectId}/issues`,
        apiToken,
        controller.signal,
      ),
    ]).then(([prResponse, issueResponse]) => {
      if (!active) {
        return;
      }
      const items: WorkspaceForgeItem[] = [];
      if (
        prResponse &&
        !prResponse.unavailable &&
        Array.isArray(prResponse.pull_requests)
      ) {
        for (const pr of prResponse.pull_requests) {
          if (
            (pr.state === "open" || pr.state === "draft") &&
            typeof pr.url === "string" &&
            pr.url.length > 0
          ) {
            items.push({
              key: `pr-${pr.number}`,
              kind: "pr",
              number: pr.number,
              title: pr.title,
              url: pr.url,
              state: pr.state,
            });
          }
        }
      }
      if (
        issueResponse &&
        !issueResponse.unavailable &&
        Array.isArray(issueResponse.issues)
      ) {
        for (const issue of issueResponse.issues) {
          if (typeof issue.url === "string" && issue.url.length > 0) {
            items.push({
              key: `issue-${issue.number}`,
              kind: "issue",
              number: issue.number,
              title: issue.title,
              url: issue.url,
              labels: issue.labels,
            });
          }
        }
      }
      setWorkspaceItems(items.slice(0, WORKSPACE_ITEMS_LIMIT));
    });
    return () => {
      active = false;
      controller.abort();
    };
  }, [apiBaseUrl, apiToken, projectId]);

  const topSites = useMemo(() => {
    return visits
      .filter((visit) => !formatUnfocusedUrl(visit.url).loopback)
      .sort((left, right) => {
        if (right.visit_count !== left.visit_count) {
          return right.visit_count - left.visit_count;
        }
        return right.last_visited_at - left.last_visited_at;
      })
      .slice(0, TOP_SITES_DISPLAY_LIMIT);
  }, [visits]);

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const target = normalizeBrowserAddress(address);
    if (!target) {
      return;
    }
    onNavigate(target);
    setAddress("");
  };

  const handleOpenLocalServer = async (server: BrowserLocalServerEntry) => {
    if (allowingPort !== null) {
      return;
    }
    setServerError(null);
    if (!server.allowed && spaceId && onAllowLocalServer) {
      setAllowingPort(server.port);
      try {
        await onAllowLocalServer(spaceId, {
          port: server.port,
          origin: server.origin,
        });
        setLocalServers((current) =>
          current.map((entry) =>
            entry.port === server.port ? { ...entry, allowed: true } : entry,
          ),
        );
      } catch (error) {
        setServerError(
          error instanceof Error && error.message
            ? error.message
            : t("Failed to allow local dev server"),
        );
        setAllowingPort(null);
        return;
      } finally {
        setAllowingPort(null);
      }
    }
    onNavigate(server.url);
  };

  const handleRemoveTopSite = async (visit: BrowserVisitEntry) => {
    if (!spaceId || !onDeleteVisit) {
      return;
    }
    setVisits((current) =>
      current.filter((entry) => entry.visit_id !== visit.visit_id),
    );
    setUndoVisit(visit);
    try {
      await onDeleteVisit(spaceId, visit.visit_id);
    } catch {
      setUndoVisit((current) =>
        current?.visit_id === visit.visit_id ? null : current,
      );
      void loadVisits(spaceId);
    }
  };

  const handleUndoRemoveTopSite = async () => {
    if (!spaceId || !undoVisit || !onRestoreVisits || undoBusy) {
      return;
    }
    const target = undoVisit;
    setUndoBusy(true);
    try {
      await onRestoreVisits(spaceId, [target]);
      setUndoVisit(null);
      setVisits((current) =>
        current.some((entry) => entry.visit_id === target.visit_id)
          ? current
          : [target, ...current],
      );
      await loadVisits(spaceId);
    } catch {
      // Keep the Undo bar available for retry.
    } finally {
      setUndoBusy(false);
    }
  };

  const showLocalServersSection = Boolean(spaceId && onListLocalServers);
  const showTopSitesSection = topSites.length > 0 || undoVisit !== null;

  return (
    <div
      data-testid="browser-start-page"
      className="absolute inset-0 z-10 flex items-start justify-center overflow-auto bg-surface/95 p-4 backdrop-blur-sm sm:items-center"
    >
      <div className="my-auto flex w-full max-w-2xl flex-col gap-4 rounded-card border border-border-strong bg-surface-raised/95 p-5 shadow-2xl">
        <div className="flex items-start gap-3">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-accent/15 text-accent">
            <Globe aria-hidden="true" className="size-4" />
          </span>
          <div className="min-w-0">
            <h2 className="text-sm font-semibold text-foreground">
              {t("New Tab")}
            </h2>
            <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
              {t(
                "Pages you open here stay in this project's isolated browser space.",
              )}
            </p>
          </div>
        </div>

        <form onSubmit={submit} className="flex min-w-0 items-center gap-2">
          <input
            aria-label={t("Start page address")}
            placeholder={t("Search or enter URL")}
            value={address}
            spellCheck={false}
            autoComplete="off"
            className="h-8 min-w-0 flex-1 rounded-md border border-border bg-surface px-2.5 font-mono text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-accent/70 focus:ring-2 focus:ring-accent/15"
            onChange={(event) => setAddress(event.target.value)}
          />
          <Button type="submit" size="sm" className="h-8 shrink-0">
            {t("Open address")}
          </Button>
        </form>

        {showLocalServersSection ? (
          <section
            data-testid="browser-new-tab-local-servers"
            className="flex flex-col gap-1.5"
          >
            <div className="flex items-center justify-between gap-2">
              <h3 className="flex items-center gap-1.5 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
                <Server aria-hidden="true" className="size-3" />
                <span>{t("Running local dev servers")}</span>
              </h3>
              <button
                type="button"
                aria-label={t("Refresh local servers")}
                title={t("Refresh local servers")}
                disabled={serversLoading}
                onClick={() => {
                  if (spaceId) {
                    void loadLocalServers(spaceId);
                  }
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground disabled:opacity-50"
              >
                <RefreshCw
                  aria-hidden="true"
                  className={serversLoading ? "size-3 animate-spin" : "size-3"}
                />
                <span>{t("Refresh")}</span>
              </button>
            </div>
            {serverError ? (
              <p role="alert" className="text-[11px] text-danger">
                {serverError}
              </p>
            ) : null}
            {localServers.length > 0 ? (
              <ul className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                {localServers.map((server) => {
                  const isAllowing = allowingPort === server.port;
                  return (
                    <li key={`${server.origin}-${server.port}`}>
                      <button
                        type="button"
                        disabled={allowingPort !== null}
                        onClick={() => void handleOpenLocalServer(server)}
                        className="flex w-full min-w-0 items-center gap-2 rounded-md border border-border bg-surface/70 px-2.5 py-2 text-left text-xs transition-colors hover:border-border-strong hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:opacity-60"
                      >
                        <span
                          aria-hidden="true"
                          className="size-2 shrink-0 rounded-full bg-success"
                        />
                        <span className="min-w-0 flex-1">
                          <span className="block truncate font-medium text-foreground">
                            {server.title ||
                              server.process_name ||
                              `:${server.port}`}
                          </span>
                          <span className="block truncate font-mono text-[11px] text-muted-foreground">
                            {server.url}
                          </span>
                        </span>
                        <Badge
                          tone={server.allowed ? "success" : "warning"}
                          className="shrink-0 text-[10px]"
                        >
                          {isAllowing
                            ? t("Allowing…")
                            : server.allowed
                              ? t("Allowed")
                              : t("Allow & open")}
                        </Badge>
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : (
              <p className="rounded-md border border-dashed border-border bg-surface/40 px-2.5 py-2 text-[11px] text-muted-foreground">
                {serversLoading
                  ? t("Scanning local ports…")
                  : t("No local dev servers detected")}
              </p>
            )}
          </section>
        ) : null}

        {workspaceItems.length > 0 ? (
          <section
            data-testid="browser-new-tab-workspace-items"
            className="flex flex-col gap-1.5"
          >
            <h3 className="text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
              {t("Workspace PRs & Issues")}
            </h3>
            <ul className="flex flex-col gap-1">
              {workspaceItems.map((item) => (
                <li key={item.key}>
                  <button
                    type="button"
                    onClick={() => onNavigate(item.url)}
                    className="flex w-full min-w-0 items-center gap-2 rounded-md border border-border bg-surface/70 px-2.5 py-1.5 text-left text-xs transition-colors hover:border-border-strong hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    {item.kind === "pr" ? (
                      <GitPullRequest
                        aria-hidden="true"
                        className="size-3.5 shrink-0 text-success"
                      />
                    ) : (
                      <CircleDot
                        aria-hidden="true"
                        className="size-3.5 shrink-0 text-accent"
                      />
                    )}
                    <span className="shrink-0 font-mono text-[11px] text-muted-foreground">
                      #{item.number}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                      {item.title}
                    </span>
                    {item.kind === "pr" && item.state === "draft" ? (
                      <Badge tone="neutral" className="shrink-0 text-[10px]">
                        {t("Draft")}
                      </Badge>
                    ) : null}
                  </button>
                </li>
              ))}
            </ul>
          </section>
        ) : null}

        {showTopSitesSection ? (
          <section
            data-testid="browser-new-tab-top-sites"
            className="flex flex-col gap-1.5"
          >
            <h3 className="text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
              {t("Suggested Top Sites")}
            </h3>
            {topSites.length > 0 ? (
              <ul className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                {topSites.map((visit) => {
                  const title = siteDisplayTitle(visit);
                  const host = siteHostname(visit.url);
                  return (
                    <li
                      key={visit.visit_id}
                      className="group relative flex min-w-0 rounded-md border border-border bg-surface/70 transition-colors hover:border-border-strong hover:bg-surface-muted"
                    >
                      <button
                        type="button"
                        onClick={() => onNavigate(visit.url)}
                        className="flex min-w-0 flex-1 flex-col gap-1 px-2.5 py-2 pr-6 text-left text-xs focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                      >
                        <span className="flex items-center gap-1.5">
                          <SiteFavicon url={visit.favicon_url} />
                          <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                            {title}
                          </span>
                        </span>
                        <span className="block truncate font-mono text-[10px] text-muted-foreground">
                          {host}
                        </span>
                      </button>
                      {spaceId && onDeleteVisit ? (
                        <button
                          type="button"
                          aria-label={t("Remove {title}", { title })}
                          title={t("Remove from top sites")}
                          onClick={() => void handleRemoveTopSite(visit)}
                          className="absolute top-1 right-1 inline-flex size-5 items-center justify-center rounded text-muted-foreground opacity-0 transition-opacity hover:bg-surface hover:text-foreground focus-visible:opacity-100 group-hover:opacity-100 group-focus-within:opacity-100"
                        >
                          <X aria-hidden="true" className="size-3" />
                        </button>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            ) : null}
            {undoVisit ? (
              <div
                role="status"
                data-testid="browser-new-tab-undo-bar"
                className="flex items-center justify-between gap-2 rounded-md border border-border bg-surface px-2.5 py-1.5 text-xs text-muted-foreground"
              >
                <span className="min-w-0 truncate">
                  {t("Removed {title}", {
                    title: siteDisplayTitle(undoVisit),
                  })}
                </span>
                {onRestoreVisits ? (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled={undoBusy}
                    className="h-6 shrink-0 px-2 text-[11px]"
                    onClick={() => void handleUndoRemoveTopSite()}
                  >
                    <RotateCcw aria-hidden="true" className="size-3" />
                    <span>{t("Undo")}</span>
                  </Button>
                ) : null}
              </div>
            ) : null}
          </section>
        ) : null}

        {quickLinks.length > 0 ? (
          <div className="flex flex-col gap-1.5">
            <h3 className="text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
              {t("Other human tabs in this space")}
            </h3>
            <ul className="flex flex-col gap-1">
              {quickLinks.map((link) => (
                <li key={link.sessionId}>
                  <button
                    type="button"
                    onClick={() => onOpenSession(link.sessionId)}
                    className="flex w-full min-w-0 items-center gap-2 rounded-md border border-border bg-surface/70 px-2.5 py-1.5 text-left text-xs transition-colors hover:border-border-strong hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                  >
                    <Globe
                      aria-hidden="true"
                      className="size-3.5 shrink-0 text-muted-foreground"
                    />
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium text-foreground">
                        {link.label}
                      </span>
                      <span className="block truncate font-mono text-[11px] text-muted-foreground">
                        {link.url}
                      </span>
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        <p className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
          <ShieldCheck
            aria-hidden="true"
            className="size-3.5 shrink-0 text-success"
          />
          {t("Braid never shares sign-in state between projects.")}
        </p>
      </div>
    </div>
  );
}
