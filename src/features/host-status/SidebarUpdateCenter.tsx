import {
  ArrowUpCircle,
  CircleAlert,
  CircleCheck,
  RefreshCw,
  X,
} from "lucide-react";
import {
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";
import type { AppUpdateProgress } from "@/platform";
import {
  type DesktopUpdateController,
  downloadLabel,
  downloadPercent,
} from "../hosts";
import { BrandMark } from "./BrandMark";
import type { ProviderUpdateRow, UpdateCenter } from "./useUpdateCenter";

/** Fixed popup width in pixels, used to clamp it to the viewport. */
const POPOVER_WIDTH = 318;
const POPOVER_GAP = 6;
const VIEWPORT_PADDING = 8;

type ProviderResult =
  | { status: "updating" }
  | { status: "updated"; advisory?: string | null }
  | { status: "failed"; message?: string };

export type SidebarUpdateCenterProps = {
  updateCenter: UpdateCenter;
  appUpdate: DesktopUpdateController;
};

function formatVersion(version: string): string {
  return /^\d/.test(version) ? `v${version}` : version;
}

function DownloadProgress({ progress }: { progress: AppUpdateProgress }) {
  const percent = downloadPercent(progress);
  return (
    <div
      role="progressbar"
      aria-label="Downloading Braid update"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent ?? undefined}
      className="ml-7 h-1.5 overflow-hidden rounded-full bg-surface-muted"
    >
      <div
        className="h-full rounded-full bg-accent transition-all"
        style={{ width: `${percent ?? 0}%` }}
      />
    </div>
  );
}

function appPhasePresentation(phase: DesktopUpdateController["phase"]): {
  version: string;
  badge: string;
  tone: BadgeTone;
} {
  switch (phase.kind) {
    case "idle":
      return { version: "Not checked", badge: "Not checked", tone: "neutral" };
    case "checking":
      return { version: "Checking…", badge: "Checking", tone: "neutral" };
    case "up_to_date":
      return { version: "Up to date", badge: "Up to date", tone: "success" };
    case "available":
      return {
        version: `v${phase.info.currentVersion} → v${phase.info.version}`,
        badge: "Update available",
        tone: "warning",
      };
    case "downloading":
      return {
        version: `v${phase.info.currentVersion} → v${phase.info.version}`,
        badge: "Downloading",
        tone: "info",
      };
    case "restart":
      return {
        version: `v${phase.info.version} (Restart to finish)`,
        badge: "Restart needed",
        tone: "warning",
      };
    case "error":
      return {
        version: phase.info
          ? `v${phase.info.currentVersion} → v${phase.info.version}`
          : "Could not check for updates",
        badge: "Failed",
        tone: "danger",
      };
  }
}

/**
 * Sidebar update center: a fixed footer trigger with a portal popover that
 * combines Braid desktop app updates and Agent CLI provider updates in compact
 * cards. Provider updates run one at a time through the digest-confirmed flow
 * while a Braid app download starts in parallel.
 */
export function SidebarUpdateCenter({
  updateCenter,
  appUpdate,
}: SidebarUpdateCenterProps) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<{
    left: number;
    bottom: number;
  } | null>(null);
  const [results, setResults] = useState<Record<string, ProviderResult>>({});
  const [queueRunning, setQueueRunning] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLDivElement | null>(null);
  const activeRef = useRef(true);
  const appPhase = appUpdate.phase;

  useEffect(() => {
    activeRef.current = true;
    return () => {
      activeRef.current = false;
    };
  }, []);

  useEffect(() => {
    setResults({});
  }, [updateCenter.checks]);

  useLayoutEffect(() => {
    if (!open) {
      setPosition(null);
      return;
    }
    const place = () => {
      const rect = triggerRef.current?.getBoundingClientRect();
      if (!rect) {
        return;
      }
      const maxLeft = Math.max(
        VIEWPORT_PADDING,
        window.innerWidth - POPOVER_WIDTH - VIEWPORT_PADDING,
      );
      setPosition({
        left: Math.max(VIEWPORT_PADDING, Math.min(rect.left, maxLeft)),
        bottom: window.innerHeight - rect.top + POPOVER_GAP,
      });
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        target &&
        (triggerRef.current?.contains(target) ||
          popupRef.current?.contains(target))
      ) {
        return;
      }
      setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [open]);

  useEscapeDismiss(open, () => setOpen(false));

  const rows = updateCenter.rows.filter(
    (row) => row.availability !== "unsupported",
  );
  const anyResultUpdating = Object.values(results).some(
    (result) => result.status === "updating",
  );
  const providerUpdateRunning =
    queueRunning ||
    updateCenter.runningProviderId !== null ||
    anyResultUpdating;
  const appBusy =
    appUpdate.busy ||
    appPhase.kind === "checking" ||
    appPhase.kind === "downloading";
  const providerBusy = updateCenter.checking || providerUpdateRunning;
  const busy = providerBusy || appBusy;
  const updating =
    providerUpdateRunning ||
    appPhase.kind === "downloading" ||
    (appUpdate.busy && appPhase.kind !== "checking");

  const resultsFailed = Object.values(results).some(
    (result) => result.status === "failed",
  );
  const hasError =
    appPhase.kind === "error" ||
    resultsFailed ||
    Boolean(updateCenter.checkError);

  const actionReadyFor = (row: ProviderUpdateRow) =>
    row.availability === "available" &&
    Boolean(row.command) &&
    Boolean(row.command_digest);
  const availableRows = rows.filter(
    (row) =>
      actionReadyFor(row) && results[row.provider_id]?.status !== "updated",
  );
  const availableCount =
    (appPhase.kind === "available" ? 1 : 0) + availableRows.length;
  const appRestartPending = appPhase.kind === "restart";
  const showDot =
    !busy && (hasError || availableCount > 0 || appRestartPending);
  const allUpToDate =
    !busy && !hasError && availableCount === 0 && !appRestartPending;

  let triggerTitle = "All updates up to date";
  if (busy) {
    triggerTitle = updating ? "Updating…" : "Checking for updates…";
  } else if (hasError) {
    triggerTitle = "An update failed";
  } else if (appRestartPending) {
    triggerTitle = "Restart Braid to finish update";
  } else if (availableCount > 0) {
    triggerTitle = `${availableCount} update${availableCount === 1 ? "" : "s"} available`;
  }

  const iconButtonClass =
    "inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:opacity-45";

  const actionButtonClass = "h-6 shrink-0 px-2";
  const badgeClass = "shrink-0 px-1.5 py-0 text-[10px] leading-4";
  const sectionTitleClass =
    "text-[10px] font-semibold tracking-widest text-muted-foreground uppercase";
  const cardClass =
    "flex flex-col gap-1 rounded-md border border-border bg-surface px-2 py-1.5";

  const setUpdated = (row: ProviderUpdateRow, advisory?: string | null) => {
    setResults((current) => ({
      ...current,
      [row.provider_id]: { status: "updated", advisory: advisory ?? null },
    }));
  };

  const setFailed = (row: ProviderUpdateRow, message?: string | null) => {
    setResults((current) => ({
      ...current,
      [row.provider_id]: {
        status: "failed",
        message: message || "Update failed.",
      },
    }));
  };

  const startProviderUpdate = async (row: ProviderUpdateRow) => {
    if (!activeRef.current || providerBusy) {
      return;
    }
    setResults((current) => ({
      ...current,
      [row.provider_id]: { status: "updating" },
    }));
    const outcome = await updateCenter.startProviderUpdate(row);
    if (!activeRef.current) {
      return;
    }
    if (outcome.ok) {
      setUpdated(row, outcome.job?.restart_advisory);
    } else {
      setFailed(row, outcome.error);
    }
  };

  const checkAll = async () => {
    if (busy) {
      return;
    }
    setResults({});
    const tasks: Promise<unknown>[] = [updateCenter.checkProviders()];
    if (appUpdate.supported && appPhase.kind !== "restart") {
      tasks.push(appUpdate.checkForUpdates());
    }
    await Promise.allSettled(tasks);
  };

  const updateAll = async () => {
    if (!activeRef.current || busy || queueRunning) {
      return;
    }
    setQueueRunning(true);
    try {
      if (appPhase.kind === "available") {
        void appUpdate.installUpdate(appPhase.info);
      }
      for (const row of availableRows) {
        if (!activeRef.current) {
          return;
        }
        await startProviderUpdate(row);
        if (!activeRef.current) {
          return;
        }
      }
    } finally {
      if (activeRef.current) {
        setQueueRunning(false);
      }
    }
  };

  const failedCount = Object.values(results).filter(
    (result) => result.status === "failed",
  ).length;
  let agentSummary = "All up to date";
  if (providerUpdateRunning) {
    agentSummary = "Updating…";
  } else if (failedCount > 0) {
    agentSummary = `${failedCount} failed`;
  } else if (availableRows.length > 0) {
    agentSummary = `${availableRows.length} update${availableRows.length === 1 ? "" : "s"} available`;
  }

  let footerLabel: string;
  let footerDisabled = false;
  let footerAction: () => void;
  if (busy) {
    footerDisabled = true;
    footerLabel = updating ? "Updating…" : "Checking…";
    footerAction = () => {};
  } else if (availableCount > 0) {
    footerLabel = `Update all (${availableCount})`;
    footerAction = () => void updateAll();
  } else if (appRestartPending) {
    footerLabel = "Restart Braid";
    footerAction = () => void appUpdate.restartApp();
  } else {
    footerLabel = "Check all updates";
    footerAction = () => void checkAll();
  }

  const appPresentation = appPhasePresentation(appPhase);

  let appAction: ReactNode = null;
  if (appPhase.kind === "idle") {
    appAction = (
      <Button
        size="sm"
        variant="secondary"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.checkForUpdates()}
      >
        Check for updates
      </Button>
    );
  } else if (appPhase.kind === "checking") {
    appAction = (
      <Button
        size="sm"
        variant="secondary"
        className={actionButtonClass}
        disabled
      >
        Checking…
      </Button>
    );
  } else if (appPhase.kind === "up_to_date") {
    appAction = (
      <Button
        size="sm"
        variant="secondary"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.checkForUpdates()}
      >
        Check again
      </Button>
    );
  } else if (appPhase.kind === "available") {
    appAction = (
      <Button
        size="sm"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.installUpdate(appPhase.info)}
      >
        Install update
      </Button>
    );
  } else if (appPhase.kind === "downloading") {
    appAction = (
      <Button
        size="sm"
        variant="secondary"
        className={actionButtonClass}
        disabled
      >
        Downloading {downloadLabel(appPhase.progress)}…
      </Button>
    );
  } else if (appPhase.kind === "restart") {
    appAction = (
      <Button
        size="sm"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.restartApp()}
      >
        Restart Braid
      </Button>
    );
  } else if (appPhase.kind === "error") {
    appAction = (
      <Button
        size="sm"
        variant="secondary"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.retry()}
      >
        Try again
      </Button>
    );
  }

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-label="Updates"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={triggerTitle}
        onClick={() => setOpen((current) => !current)}
        className={cn(
          "relative inline-flex size-7 shrink-0 items-center justify-center rounded-md transition-colors",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          "hover:bg-surface-muted hover:text-foreground",
          open ? "bg-surface-muted text-foreground" : "text-muted-foreground",
          hasError
            ? "text-danger hover:bg-danger-surface hover:text-danger"
            : availableCount > 0 || appRestartPending
              ? "bg-warning-surface text-warning hover:bg-warning-surface/80 hover:text-warning"
              : allUpToDate
                ? "text-muted-foreground opacity-60 hover:opacity-100"
                : "",
        )}
      >
        {busy ? (
          <Spinner className="size-4" />
        ) : hasError ? (
          <CircleAlert aria-hidden="true" className="size-4" />
        ) : availableCount > 0 || appRestartPending ? (
          <ArrowUpCircle aria-hidden="true" className="size-4" />
        ) : (
          <CircleCheck aria-hidden="true" className="size-4" />
        )}
        {showDot ? (
          <span
            aria-hidden="true"
            className={cn(
              "absolute top-0.5 right-0.5 size-1.5 rounded-full",
              hasError ? "bg-danger" : "bg-warning",
            )}
          />
        ) : null}
      </button>
      {open && position
        ? createPortal(
            <div
              ref={popupRef}
              role="dialog"
              aria-label="Updates"
              style={{
                left: position.left,
                bottom: position.bottom,
                width: POPOVER_WIDTH,
              }}
              className="fixed z-40 flex max-h-[480px] flex-col gap-1.5 overflow-y-auto rounded-card border border-border-strong bg-surface-raised p-1.5 shadow-2xl"
            >
              <header className="flex items-center justify-between gap-2 px-1">
                <h2 className="text-[11px] font-semibold tracking-wider text-foreground uppercase">
                  Updates
                </h2>
                <div className="flex items-center gap-0.5">
                  <button
                    type="button"
                    aria-label="Check all updates"
                    title="Check all updates"
                    disabled={busy}
                    onClick={() => void checkAll()}
                    className={iconButtonClass}
                  >
                    <RefreshCw aria-hidden="true" className="size-3.5" />
                  </button>
                  <button
                    type="button"
                    aria-label="Close updates"
                    title="Close updates"
                    onClick={() => setOpen(false)}
                    className={iconButtonClass}
                  >
                    <X aria-hidden="true" className="size-3.5" />
                  </button>
                </div>
              </header>

              {appUpdate.supported ? (
                <section
                  aria-label="Braid app"
                  className="flex flex-col gap-1 border-b border-border/60 pb-1.5"
                >
                  <h3 className={cn("px-1", sectionTitleClass)}>Braid app</h3>
                  <div data-testid="update-center-app" className={cardClass}>
                    <div className="flex items-center gap-2">
                      <BrandMark className="size-5 shrink-0 text-foreground" />
                      <div className="flex min-w-0 flex-1 flex-col gap-px">
                        <div className="flex items-center justify-between gap-1.5">
                          <span className="truncate text-[13px] leading-4 font-medium text-foreground">
                            Braid
                          </span>
                          <Badge
                            tone={appPresentation.tone}
                            className={badgeClass}
                          >
                            {appPresentation.badge}
                          </Badge>
                        </div>
                        <span className="truncate font-mono text-[11px] leading-4 tabular-nums text-muted-foreground">
                          {appPresentation.version}
                        </span>
                      </div>
                      {appAction}
                    </div>
                    {appPhase.kind === "downloading" ? (
                      <DownloadProgress progress={appPhase.progress} />
                    ) : null}
                    {appPhase.kind === "restart" ? (
                      <p className="pl-7 text-[11px] leading-4 text-muted-foreground">
                        Restart Braid to finish installing.
                      </p>
                    ) : null}
                    {appPhase.kind === "error" ? (
                      <p
                        role="alert"
                        className="rounded-md border border-danger/60 bg-danger-surface px-2 py-1 text-[11px] leading-4 text-danger"
                      >
                        {appPhase.message}
                      </p>
                    ) : null}
                  </div>
                </section>
              ) : null}

              <section aria-label="Agent tools" className="flex flex-col gap-1">
                <div className="flex items-center justify-between gap-2 px-1">
                  <h3 className={sectionTitleClass}>Agent tools</h3>
                  <span className="text-[10px] text-muted-foreground">
                    {agentSummary}
                  </span>
                </div>
                {updateCenter.checkError ? (
                  <p
                    role="alert"
                    className="rounded-md border border-danger/60 bg-danger-surface px-2 py-1 text-[11px] leading-4 text-danger"
                  >
                    {updateCenter.checkError}
                  </p>
                ) : null}
                {rows.length === 0 ? (
                  <p className="px-1 text-[11px] leading-4 text-muted-foreground">
                    No agent tools are available on this host.
                  </p>
                ) : (
                  <ul className="flex flex-col gap-1">
                    {rows.map((row) => {
                      const result = results[row.provider_id];
                      const actionReady = actionReadyFor(row);
                      const badge: { label: string; tone: BadgeTone } =
                        result?.status === "updating"
                          ? { label: "Updating", tone: "info" }
                          : result?.status === "updated"
                            ? { label: "Updated", tone: "success" }
                            : result?.status === "failed"
                              ? { label: "Failed", tone: "danger" }
                              : actionReady
                                ? { label: "Update available", tone: "warning" }
                                : row.availability === "up_to_date"
                                  ? { label: "Up to date", tone: "success" }
                                  : { label: "Unknown", tone: "neutral" };
                      let versionLine: ReactNode;
                      if (result?.status === "updated") {
                        versionLine = row.latest_version
                          ? `${formatVersion(row.latest_version)} (Up to date)`
                          : "Updated";
                      } else if (row.availability === "available") {
                        versionLine = (
                          <>
                            <span>
                              {formatVersion(
                                row.installed_version ?? "Not detected",
                              )}
                            </span>
                            {" → "}
                            <span className="font-medium text-foreground">
                              {formatVersion(row.latest_version ?? "Update")}
                            </span>
                          </>
                        );
                      } else if (row.availability === "up_to_date") {
                        versionLine = `${formatVersion(row.installed_version ?? "Not detected")} (Up to date)`;
                      } else {
                        versionLine = row.installed_version
                          ? formatVersion(row.installed_version)
                          : "Version unavailable";
                      }
                      let rowAction: ReactNode = null;
                      if (result?.status === "updating") {
                        rowAction = (
                          <Button
                            size="sm"
                            variant="secondary"
                            className={actionButtonClass}
                            disabled
                          >
                            Updating…
                          </Button>
                        );
                      } else if (result?.status === "failed") {
                        rowAction = (
                          <Button
                            size="sm"
                            variant="secondary"
                            className={actionButtonClass}
                            aria-label={`Retry ${row.display_name}`}
                            disabled={providerBusy}
                            onClick={() => void startProviderUpdate(row)}
                          >
                            Retry
                          </Button>
                        );
                      } else if (!result && actionReady) {
                        rowAction = (
                          <Button
                            size="sm"
                            variant="secondary"
                            className={actionButtonClass}
                            aria-label={`Update ${row.display_name}`}
                            disabled={providerBusy}
                            onClick={() => void startProviderUpdate(row)}
                          >
                            Update
                          </Button>
                        );
                      }
                      return (
                        <li
                          key={row.provider_id}
                          data-provider-id={row.provider_id}
                          className={cardClass}
                        >
                          <div className="flex items-center gap-2">
                            <AgentLogo
                              providerId={row.provider_id}
                              className="size-5 shrink-0"
                            />
                            <div className="flex min-w-0 flex-1 flex-col gap-px">
                              <div className="flex items-center justify-between gap-1.5">
                                <span className="truncate text-[13px] leading-4 font-medium text-foreground">
                                  {row.display_name}
                                </span>
                                <Badge tone={badge.tone} className={badgeClass}>
                                  {badge.label}
                                </Badge>
                              </div>
                              <span className="truncate font-mono text-[11px] leading-4 tabular-nums text-muted-foreground">
                                {versionLine}
                              </span>
                            </div>
                            {rowAction}
                          </div>
                          {result?.status === "updated" ? (
                            <p className="pl-7 text-[11px] leading-4 text-muted-foreground">
                              {result.advisory ||
                                "Updated · restart new session to take effect"}
                            </p>
                          ) : null}
                          {result?.status === "failed" ? (
                            <p
                              role="alert"
                              className="rounded-md border border-danger/60 bg-danger-surface px-2 py-1 text-[11px] leading-4 text-danger"
                            >
                              {result.message || "Update failed."}
                            </p>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>

              <div className="flex justify-end border-t border-border/60 pt-1.5">
                <Button
                  size="sm"
                  className="w-full"
                  disabled={footerDisabled}
                  onClick={footerAction}
                >
                  {footerLabel}
                </Button>
              </div>
            </div>,
            document.body,
          )
        : null}
    </>
  );
}
