import {
  ArrowUpCircle,
  Check,
  CircleAlert,
  CircleCheck,
  RefreshCw,
  Sparkles,
  X,
} from "lucide-react";
import {
  type ComponentProps,
  type ReactNode,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { type Translate, useT } from "@/lib/i18n";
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
const POPOVER_WIDTH = 376;
const POPOVER_GAP = 6;
const VIEWPORT_PADDING = 8;

type ProviderResult =
  | { status: "updating" }
  | { status: "updated"; advisory?: string | null }
  | { status: "failed"; message?: string | null };

export type SidebarUpdateCenterProps = {
  updateCenter: UpdateCenter;
  appUpdate: DesktopUpdateController;
};

const NAME_CLASS =
  "shrink-0 text-[13px] font-medium whitespace-nowrap text-foreground";
const VERSION_LINE_CLASS =
  "flex min-w-0 flex-1 flex-wrap items-baseline gap-x-1 gap-y-0.5 font-mono text-[11px] leading-normal tabular-nums text-muted-foreground";

function formatVersion(version: string): string {
  return /^\d/.test(version) ? `v${version}` : version;
}

function SuccessCheck({ label }: { label: string }) {
  return (
    <span
      role="img"
      aria-label={label}
      title={label}
      className="inline-flex shrink-0"
    >
      <Check aria-hidden="true" className="size-3.5 text-success" />
    </span>
  );
}

function DangerStrip({
  message,
  action,
  className,
}: {
  message: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div
      role="alert"
      className={cn(
        "flex items-start gap-1.5 rounded-md border border-danger/60 bg-danger-surface px-2 py-1 text-[11px] leading-4 text-danger",
        className,
      )}
    >
      <CircleAlert aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{message}</span>
      {action}
    </div>
  );
}

function TextAction({ className, ...props }: ComponentProps<"button">) {
  return (
    <button
      type="button"
      {...props}
      className={cn(
        "shrink-0 cursor-pointer text-[11px] font-medium underline underline-offset-2 transition-opacity hover:opacity-80 disabled:cursor-not-allowed disabled:opacity-45",
        className,
      )}
    />
  );
}

function VersionSpans({
  installed,
  latest,
  t,
}: {
  installed: string | null;
  latest: string | null;
  t: Translate;
}) {
  if (installed && latest) {
    return (
      <>
        <span className="[overflow-wrap:anywhere]">
          {formatVersion(installed)}
        </span>{" "}
        <span aria-hidden="true" className="text-muted-foreground">
          →
        </span>{" "}
        <span className="font-semibold text-accent [overflow-wrap:anywhere]">
          {formatVersion(latest)}
        </span>
      </>
    );
  }
  if (latest) {
    return (
      <span className="font-semibold text-accent [overflow-wrap:anywhere]">
        {formatVersion(latest)}
      </span>
    );
  }
  if (installed) {
    return (
      <span className="[overflow-wrap:anywhere]">
        {formatVersion(installed)}
      </span>
    );
  }
  return <span>{t("Version unavailable")}</span>;
}

function SingleVersion({
  version,
  t,
}: {
  version: string | null;
  t: Translate;
}) {
  return version ? (
    <span className="[overflow-wrap:anywhere]">{formatVersion(version)}</span>
  ) : (
    <span>{t("Version unavailable")}</span>
  );
}

function DownloadProgress({ progress }: { progress: AppUpdateProgress }) {
  const t = useT();
  const percent = downloadPercent(progress);
  return (
    <div
      role="progressbar"
      aria-label={t("Downloading Braid update")}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent ?? undefined}
      className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-surface-muted"
    >
      <div
        className="h-full rounded-full bg-accent transition-all"
        style={{ width: `${percent ?? 0}%` }}
      />
    </div>
  );
}

/**
 * Sidebar update center: a fixed footer trigger with a portal popover that
 * combines Braid desktop app updates and Agent CLI provider updates in compact
 * rows. Provider updates run one at a time through the digest-confirmed flow
 * while a Braid app download starts in parallel.
 */
export function SidebarUpdateCenter({
  updateCenter,
  appUpdate,
}: SidebarUpdateCenterProps) {
  const t = useT();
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

  let triggerTitle = t("All updates up to date");
  if (busy) {
    triggerTitle = updating ? t("Updating…") : t("Checking for updates…");
  } else if (hasError) {
    triggerTitle = t("An update failed");
  } else if (appRestartPending) {
    triggerTitle = t("Restart Braid to finish update");
  } else if (availableCount > 0) {
    triggerTitle = t(
      availableCount === 1
        ? "{count} update available"
        : "{count} updates available",
      { count: availableCount },
    );
  }

  const iconButtonClass =
    "inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:opacity-45";
  const actionButtonClass = "shrink-0 px-2";
  const sectionTitleClass =
    "shrink-0 text-[10px] font-semibold tracking-wider text-muted-foreground uppercase";

  const setUpdated = (row: ProviderUpdateRow, advisory?: string | null) => {
    setResults((current) => ({
      ...current,
      [row.provider_id]: { status: "updated", advisory: advisory ?? null },
    }));
  };

  const setFailed = (row: ProviderUpdateRow, message?: string | null) => {
    setResults((current) => ({
      ...current,
      [row.provider_id]: { status: "failed", message: message ?? null },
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

  const appVersionPair = (current: string, next: string) => (
    <VersionSpans installed={current} latest={next} t={t} />
  );

  let appVersion: ReactNode = null;
  let appAction: ReactNode = null;
  let appError: ReactNode = null;
  if (appPhase.kind === "idle") {
    appVersion = (
      <span className="font-sans text-muted-foreground">
        {t("Not checked")}
      </span>
    );
  } else if (appPhase.kind === "checking") {
    appVersion = <Skeleton className="h-3 w-20 shrink-0 rounded" />;
  } else if (appPhase.kind === "up_to_date") {
    appVersion = (
      <span className="font-sans text-muted-foreground">{t("Up to date")}</span>
    );
    appAction = <SuccessCheck label={t("Up to date")} />;
  } else if (appPhase.kind === "available") {
    appVersion = appVersionPair(
      appPhase.info.currentVersion,
      appPhase.info.version,
    );
    appAction = (
      <Button
        size="sm"
        variant={availableCount === 1 ? "default" : "outline"}
        className={actionButtonClass}
        aria-label={t("Update Braid desktop")}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.installUpdate(appPhase.info)}
      >
        {t("Update")}
      </Button>
    );
  } else if (appPhase.kind === "downloading") {
    appVersion = appVersionPair(
      appPhase.info.currentVersion,
      appPhase.info.version,
    );
    appAction = (
      <span className="shrink-0 font-mono text-[11px] tabular-nums text-accent">
        {downloadLabel(appPhase.progress)}
      </span>
    );
  } else if (appPhase.kind === "restart") {
    appVersion = appVersionPair(
      appPhase.info.currentVersion,
      appPhase.info.version,
    );
    appAction = (
      <Button
        size="sm"
        className={actionButtonClass}
        disabled={appUpdate.busy}
        onClick={() => void appUpdate.restartApp()}
      >
        {t("Restart Braid")}
      </Button>
    );
  } else if (appPhase.kind === "error") {
    appVersion = appPhase.info
      ? appVersionPair(appPhase.info.currentVersion, appPhase.info.version)
      : null;
    appError = (
      <DangerStrip
        className="mt-1.5"
        message={appPhase.message}
        action={
          <TextAction
            disabled={appUpdate.busy}
            onClick={() => void appUpdate.retry()}
          >
            {t("Retry")}
          </TextAction>
        }
      />
    );
  }

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-label={t("Updates")}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={triggerTitle}
        onClick={() => setOpen((current) => !current)}
        className={cn(
          "relative inline-flex size-6 shrink-0 items-center justify-center rounded-md transition-colors",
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
          <Spinner size="md" />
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
              aria-label={t("Updates")}
              style={{
                left: position.left,
                bottom: position.bottom,
                width: POPOVER_WIDTH,
              }}
              className="fixed z-40 flex max-h-[480px] flex-col overflow-hidden rounded-card border border-border-strong bg-surface-raised shadow-2xl"
            >
              <header className="flex shrink-0 items-center justify-between gap-2 px-3 pt-2.5 pb-2">
                <h2 className="text-[11px] font-semibold tracking-wider text-foreground uppercase">
                  {t("Updates")}
                </h2>
                <div className="flex items-center gap-0.5">
                  <button
                    type="button"
                    aria-label={t("Check for updates")}
                    title={t("Check for updates")}
                    disabled={busy}
                    onClick={() => void checkAll()}
                    className={iconButtonClass}
                  >
                    {busy ? (
                      <Spinner size="md" />
                    ) : (
                      <RefreshCw aria-hidden="true" className="size-3.5" />
                    )}
                  </button>
                  <button
                    type="button"
                    aria-label={t("Close updates")}
                    title={t("Close updates")}
                    onClick={() => setOpen(false)}
                    className={iconButtonClass}
                  >
                    <X aria-hidden="true" className="size-3.5" />
                  </button>
                </div>
              </header>

              <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto px-1.5 pb-1.5">
                {appUpdate.supported ? (
                  <div
                    data-testid="update-center-app"
                    className="rounded-md border border-border bg-surface p-2"
                  >
                    <div className="flex min-h-7 items-center gap-2.5">
                      <span className="flex size-6 shrink-0 items-center justify-center text-foreground">
                        <BrandMark className="size-5 shrink-0" />
                      </span>
                      <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-1 gap-y-0.5">
                        <span className={NAME_CLASS}>{t("Braid desktop")}</span>
                        <span className={VERSION_LINE_CLASS}>{appVersion}</span>
                      </div>
                      {appAction}
                    </div>
                    {appPhase.kind === "downloading" ? (
                      <DownloadProgress progress={appPhase.progress} />
                    ) : null}
                    {appError}
                  </div>
                ) : null}

                <section
                  aria-label={t("Agent tools")}
                  className="flex flex-col gap-1"
                >
                  <div className="flex items-center gap-2 px-1">
                    <h3 className={sectionTitleClass}>{t("Agent tools")}</h3>
                    <span
                      aria-hidden="true"
                      className="h-px flex-1 bg-border"
                    />
                  </div>
                  {updateCenter.checkError ? (
                    <DangerStrip
                      message={updateCenter.checkError}
                      action={
                        <TextAction
                          disabled={busy}
                          onClick={() => void checkAll()}
                        >
                          {t("Retry")}
                        </TextAction>
                      }
                    />
                  ) : null}
                  {rows.length === 0 ? (
                    <div className="flex items-center gap-2 px-2 py-1.5 text-[11px] leading-4 text-muted-foreground">
                      <Sparkles
                        aria-hidden="true"
                        className="size-3.5 shrink-0"
                      />
                      <span>
                        {t("No agent tools are available on this host.")}
                      </span>
                    </div>
                  ) : (
                    <ul className="flex flex-col gap-0.5">
                      {rows.map((row) => {
                        const result = results[row.provider_id];
                        const actionReady = actionReadyFor(row);
                        let versionContent: ReactNode;
                        if (updateCenter.checking) {
                          versionContent = (
                            <Skeleton className="h-3 w-20 shrink-0 rounded" />
                          );
                        } else if (result?.status === "updated") {
                          versionContent = (
                            <SingleVersion
                              version={
                                row.latest_version ?? row.installed_version
                              }
                              t={t}
                            />
                          );
                        } else if (
                          result?.status === "updating" ||
                          result?.status === "failed" ||
                          actionReady
                        ) {
                          versionContent = (
                            <VersionSpans
                              installed={row.installed_version}
                              latest={row.latest_version}
                              t={t}
                            />
                          );
                        } else if (row.availability === "up_to_date") {
                          versionContent = (
                            <SingleVersion
                              version={row.installed_version}
                              t={t}
                            />
                          );
                        } else if (row.installed_version) {
                          versionContent = (
                            <>
                              <span className="[overflow-wrap:anywhere]">
                                {formatVersion(row.installed_version)}
                              </span>{" "}
                              <span>{t("Unknown")}</span>
                            </>
                          );
                        } else {
                          versionContent = (
                            <span>{t("Version unavailable")}</span>
                          );
                        }

                        let rowAction: ReactNode = null;
                        if (updateCenter.checking) {
                          rowAction = null;
                        } else if (result?.status === "updating") {
                          rowAction = (
                            <span className="flex shrink-0 items-center gap-1 text-[11px] text-muted-foreground">
                              <Spinner size="xs" />
                              {t("Updating…")}
                            </span>
                          );
                        } else if (result?.status === "updated") {
                          rowAction = (
                            <div className="flex min-w-0 shrink-0 items-center gap-1.5">
                              <span className="max-w-[160px] text-right text-[10.5px] leading-tight text-muted-foreground [overflow-wrap:anywhere]">
                                {result.advisory ||
                                  t("Takes effect in new sessions")}
                              </span>
                              <SuccessCheck label={t("Up to date")} />
                            </div>
                          );
                        } else if (result?.status === "failed") {
                          rowAction = null;
                        } else if (actionReady) {
                          rowAction = (
                            <Button
                              size="sm"
                              variant={
                                availableCount === 1 ? "default" : "outline"
                              }
                              className={actionButtonClass}
                              aria-label={t("Update {name}", {
                                name: row.display_name,
                              })}
                              disabled={providerBusy}
                              onClick={() => void startProviderUpdate(row)}
                            >
                              {t("Update")}
                            </Button>
                          );
                        } else if (row.availability === "up_to_date") {
                          rowAction = <SuccessCheck label={t("Up to date")} />;
                        }

                        return (
                          <li
                            key={row.provider_id}
                            data-provider-id={row.provider_id}
                            className="rounded-md px-2 py-1.5 transition-colors hover:bg-surface-muted"
                          >
                            <div className="flex min-h-7 items-center gap-2.5">
                              <span className="flex size-6 shrink-0 items-center justify-center">
                                <AgentLogo
                                  providerId={row.provider_id}
                                  className="size-5 shrink-0"
                                />
                              </span>
                              <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-1 gap-y-0.5">
                                <span className={NAME_CLASS}>
                                  {row.display_name}
                                </span>
                                <span className={VERSION_LINE_CLASS}>
                                  {versionContent}
                                </span>
                              </div>
                              {rowAction}
                            </div>
                            {!updateCenter.checking &&
                            result?.status === "failed" ? (
                              <DangerStrip
                                className="mt-1.5"
                                message={result.message || t("Update failed.")}
                                action={
                                  <TextAction
                                    aria-label={t("Retry {name}", {
                                      name: row.display_name,
                                    })}
                                    disabled={providerBusy}
                                    onClick={() =>
                                      void startProviderUpdate(row)
                                    }
                                  >
                                    {t("Retry")}
                                  </TextAction>
                                }
                              />
                            ) : null}
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>
              </div>

              {availableCount > 1 && !busy ? (
                <div className="shrink-0 border-t border-border/60 p-1.5">
                  <Button
                    size="sm"
                    className="h-7 w-full"
                    aria-label={t("Update all {count}", {
                      count: availableCount,
                    })}
                    onClick={() => void updateAll()}
                  >
                    {t("Update all")}
                    <span className="rounded-full bg-accent-foreground/20 px-1.5 text-[10px] leading-4 tabular-nums">
                      {availableCount}
                    </span>
                  </Button>
                </div>
              ) : null}
            </div>,
            document.body,
          )
        : null}
    </>
  );
}
