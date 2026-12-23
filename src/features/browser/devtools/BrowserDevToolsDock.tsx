import type {
  BrowserAction,
  BrowserConsoleEntry,
  BrowserConsoleLevel,
  BrowserGrabPayload,
  BrowserNetworkResponse,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Bug,
  Code2,
  History,
  Network,
  RefreshCw,
  Send,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import {
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { requestComposerInsert } from "@/lib/composer-insert";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type BrowserDevToolsTab = "elements" | "console" | "network" | "audit";
export type BrowserDevToolsDockPosition = "bottom" | "right";

export type BrowserDevToolsDockProps = {
  open: boolean;
  onClose: () => void;
  tab: BrowserDevToolsTab;
  onTabChange: (tab: BrowserDevToolsTab) => void;
  dockPosition: BrowserDevToolsDockPosition;
  dockRatio: number;
  onDockPositionChange: (position: BrowserDevToolsDockPosition) => void;
  onDockRatioChange: (ratio: number) => void;
  inspectedElement: BrowserGrabPayload | null;
  network: BrowserNetworkResponse | null;
  actions: BrowserAction[];
  sessionId: string | null;
  threadId: string | null;
  onRefresh?: () => void | Promise<void>;
  onClearConsole?: () => void | Promise<void>;
};

type ConsoleFilter = "all" | BrowserConsoleLevel;

const CONSOLE_FILTERS: readonly ConsoleFilter[] = [
  "all",
  "error",
  "warning",
  "info",
  "debug",
];
const MIN_RATIO = 15;
const MAX_RATIO = 85;

function clockText(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  return date.toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function durationText(duration: number | null | undefined): string {
  if (typeof duration !== "number" || !Number.isFinite(duration)) {
    return "";
  }
  if (duration >= 1000) {
    return `${(duration / 1000).toFixed(2)}s`;
  }
  return `${Math.round(duration)}ms`;
}

function responseTone(
  status: number | null | undefined,
  failed: boolean,
): BadgeTone {
  if (failed) {
    return "danger";
  }
  if (status === null || status === undefined) {
    return "neutral";
  }
  if (status >= 500) {
    return "danger";
  }
  if (status >= 400) {
    return "warning";
  }
  return status >= 200 && status < 400 ? "success" : "neutral";
}

function consoleTone(level: BrowserConsoleLevel): BadgeTone {
  if (level === "error") {
    return "danger";
  }
  if (level === "warning") {
    return "warning";
  }
  if (level === "info") {
    return "info";
  }
  return "neutral";
}

function clampRatio(value: number): number {
  return Math.round(Math.max(MIN_RATIO, Math.min(MAX_RATIO, value)) * 10) / 10;
}

/**
 * Docked browser DevTools with Elements, Console, Network and Audit tabs.
 * Supports bottom and right docking with a draggable 15%–85% split handle.
 */
export function BrowserDevToolsDock({
  open,
  onClose,
  tab,
  onTabChange,
  dockPosition,
  dockRatio,
  onDockPositionChange,
  onDockRatioChange,
  inspectedElement,
  network,
  actions,
  sessionId,
  threadId,
  onRefresh,
  onClearConsole,
}: BrowserDevToolsDockProps) {
  const t = useT();
  const rootRef = useRef<HTMLElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const [consoleFilter, setConsoleFilter] = useState<ConsoleFilter>("all");
  const [clearing, setClearing] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  useEscapeDismiss(open, onClose);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  const consoleEntries = useMemo(
    () => network?.console ?? [],
    [network?.console],
  );
  const errorEntries = useMemo(
    () => consoleEntries.filter((entry) => entry.level === "error"),
    [consoleEntries],
  );
  const filteredConsole = useMemo(
    () =>
      consoleFilter === "all"
        ? consoleEntries
        : consoleEntries.filter((entry) => entry.level === consoleFilter),
    [consoleEntries, consoleFilter],
  );
  const networkEntries = network?.entries ?? [];
  const orderedActions = useMemo(
    () =>
      [...actions].sort((left, right) => right.started_at - left.started_at),
    [actions],
  );

  if (!open) {
    return null;
  }

  const filterLabels: Record<ConsoleFilter, string> = {
    all: t("All"),
    error: t("Error"),
    warning: t("Warning"),
    info: t("Info"),
    debug: t("Debug"),
    unknown: t("Unknown"),
  };

  const handleResizeStart = (event: ReactPointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    const container = rootRef.current?.parentElement;
    if (!container) {
      return;
    }
    const rect = container.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) {
      return;
    }
    const move = (moveEvent: PointerEvent) => {
      const raw =
        dockPosition === "right"
          ? ((rect.right - moveEvent.clientX) / rect.width) * 100
          : ((rect.bottom - moveEvent.clientY) / rect.height) * 100;
      onDockRatioChange(clampRatio(raw));
    };
    const stop = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", stop);
      window.removeEventListener("pointercancel", stop);
      if (dragCleanupRef.current === stop) {
        dragCleanupRef.current = null;
      }
    };
    dragCleanupRef.current?.();
    dragCleanupRef.current = stop;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", stop);
    window.addEventListener("pointercancel", stop);
  };

  const handleRefresh = async () => {
    if (!onRefresh || refreshing) {
      return;
    }
    setRefreshing(true);
    try {
      await onRefresh();
    } finally {
      setRefreshing(false);
    }
  };

  const handleClearConsole = async () => {
    if (!onClearConsole || clearing) {
      return;
    }
    setClearing(true);
    try {
      await onClearConsole();
    } finally {
      setClearing(false);
    }
  };

  const handleSendErrors = () => {
    if (!threadId || errorEntries.length === 0) {
      return;
    }
    const lines = errorEntries.map((entry: BrowserConsoleEntry) => {
      const location = entry.url
        ? `${entry.url}${typeof entry.line === "number" ? `:${entry.line}` : ""}`
        : "";
      return `- [${clockText(entry.timestamp)}] ${location ? `${location} ` : ""}${entry.text}`;
    });
    requestComposerInsert(
      threadId,
      [
        t("Browser console errors ({count})", {
          count: errorEntries.length,
        }),
        ...lines,
      ].join("\n"),
    );
  };

  const tabs: Array<{
    id: BrowserDevToolsTab;
    label: string;
    Icon: typeof Code2;
  }> = [
    { id: "elements", label: t("Elements"), Icon: Code2 },
    { id: "console", label: t("Console"), Icon: Terminal },
    { id: "network", label: t("Network"), Icon: Network },
    { id: "audit", label: t("Audit"), Icon: History },
  ];

  return (
    <aside
      ref={rootRef}
      aria-label={t("Browser DevTools")}
      data-testid="browser-devtools-dock"
      data-dock-position={dockPosition}
      data-active-tab={tab}
      style={
        dockPosition === "right"
          ? { width: `${dockRatio}%` }
          : { height: `${dockRatio}%` }
      }
      className={cn(
        "relative flex min-h-0 min-w-0 shrink-0 flex-col bg-surface-raised text-xs shadow-lg",
        dockPosition === "right"
          ? "border-l border-border-strong"
          : "border-t border-border-strong",
      )}
    >
      <hr
        aria-label={t("Resize DevTools")}
        aria-orientation={dockPosition === "right" ? "vertical" : "horizontal"}
        data-testid="browser-devtools-resize"
        onPointerDown={handleResizeStart}
        className={cn(
          "absolute z-10 m-0 touch-none border-0",
          dockPosition === "right"
            ? "inset-y-0 -left-1 w-2 cursor-col-resize"
            : "inset-x-0 -top-1 h-2 cursor-row-resize",
        )}
      />
      <header className="flex shrink-0 items-center gap-1.5 border-b border-border px-2 py-1">
        <Bug aria-hidden="true" className="size-3.5 shrink-0 text-accent" />
        <span className="min-w-0 flex-1 truncate text-xs font-semibold text-foreground">
          {t("DevTools")}
        </span>
        <button
          type="button"
          aria-label={t("Refresh")}
          title={t("Refresh")}
          disabled={refreshing}
          onClick={() => void handleRefresh()}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground disabled:opacity-40"
        >
          <RefreshCw
            aria-hidden="true"
            className={cn("size-3.5", refreshing && "animate-spin")}
          />
        </button>
        <fieldset
          aria-label={t("Dock position")}
          className="m-0 flex shrink-0 items-center gap-0.5 rounded-md border border-border p-0.5"
        >
          <button
            type="button"
            aria-pressed={dockPosition === "bottom"}
            onClick={() => onDockPositionChange("bottom")}
            className={cn(
              "rounded-sm px-1.5 py-0.5 text-[10px] transition-colors",
              dockPosition === "bottom"
                ? "bg-accent/15 text-accent"
                : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
            )}
          >
            {t("Bottom")}
          </button>
          <button
            type="button"
            aria-pressed={dockPosition === "right"}
            onClick={() => onDockPositionChange("right")}
            className={cn(
              "rounded-sm px-1.5 py-0.5 text-[10px] transition-colors",
              dockPosition === "right"
                ? "bg-accent/15 text-accent"
                : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
            )}
          >
            {t("Right")}
          </button>
        </fieldset>
        <button
          type="button"
          aria-label={t("Close DevTools")}
          title={t("Close DevTools")}
          onClick={onClose}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
        >
          <X aria-hidden="true" className="size-3.5" />
        </button>
      </header>

      <div
        role="tablist"
        aria-label={t("DevTools tabs")}
        className="flex shrink-0 items-center gap-1 overflow-x-auto border-b border-border px-2 py-1"
      >
        {tabs.map(({ id, label, Icon }) => {
          const active = tab === id;
          const count =
            id === "console"
              ? consoleEntries.length
              : id === "network"
                ? networkEntries.length
                : id === "audit"
                  ? orderedActions.length
                  : null;
          return (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={active}
              data-testid={`browser-devtools-tab-${id}`}
              onClick={() => onTabChange(id)}
              className={cn(
                "inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[11px] transition-colors",
                active
                  ? "bg-surface-muted font-medium text-foreground"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              <Icon aria-hidden="true" className="size-3" />
              <span>{label}</span>
              {count !== null ? (
                <span className="font-mono text-[9px] text-muted-foreground">
                  {count}
                </span>
              ) : null}
            </button>
          );
        })}
      </div>

      <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-2.5">
        {tab === "elements" ? (
          inspectedElement ? (
            <div
              data-testid="browser-devtools-inspected-element"
              className="flex flex-col gap-2.5"
            >
              <section className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  <code className="rounded bg-accent/10 px-1.5 py-0.5 font-mono text-[11px] font-semibold text-accent">
                    {`<${inspectedElement.tag_name}>`}
                  </code>
                  {inspectedElement.role ? (
                    <Badge tone="neutral" className="px-1.5 py-0 text-[10px]">
                      {inspectedElement.role}
                    </Badge>
                  ) : null}
                </div>
                <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-1 text-[11px]">
                  <dt className="text-muted-foreground">{t("Selector")}</dt>
                  <dd className="min-w-0 truncate font-mono text-foreground">
                    {inspectedElement.selector}
                  </dd>
                  <dt className="text-muted-foreground">{t("Source file")}</dt>
                  <dd className="min-w-0 truncate font-mono text-foreground">
                    {inspectedElement.source_file?.trim() || "—"}
                  </dd>
                  <dt className="text-muted-foreground">{t("Element path")}</dt>
                  <dd className="min-w-0 break-all font-mono text-muted-foreground">
                    {inspectedElement.element_path || "—"}
                  </dd>
                </dl>
              </section>

              <section className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
                <h3 className="text-[11px] font-semibold text-foreground">
                  {t("React components")}
                </h3>
                <p
                  data-testid="browser-devtools-react-stack"
                  className="break-words font-mono text-[11px] text-muted-foreground"
                >
                  {inspectedElement.react_components.length > 0
                    ? inspectedElement.react_components.join(" > ")
                    : "—"}
                </p>
              </section>

              <section className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
                <h3 className="text-[11px] font-semibold text-foreground">
                  {t("DOM")}
                </h3>
                <pre className="max-h-64 overflow-auto rounded bg-background/60 p-2 font-mono text-[10px] whitespace-pre-wrap text-foreground/90">
                  {inspectedElement.html_snippet || "—"}
                </pre>
              </section>

              <section className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
                <h3 className="text-[11px] font-semibold text-foreground">
                  {t("Computed styles")}
                </h3>
                {Object.entries(inspectedElement.computed_styles ?? {}).length >
                0 ? (
                  <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-2 gap-y-0.5 font-mono text-[10px]">
                    {Object.entries(inspectedElement.computed_styles).map(
                      ([key, value]) => (
                        <div key={key} className="contents">
                          <dt className="text-muted-foreground">{key}:</dt>
                          <dd className="break-all text-foreground">{value}</dd>
                        </div>
                      ),
                    )}
                  </dl>
                ) : (
                  <p className="text-[11px] text-muted-foreground">—</p>
                )}
              </section>
            </div>
          ) : (
            <p
              data-testid="browser-devtools-elements-empty"
              className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-[11px] text-muted-foreground"
            >
              {t(
                "Right-click the canvas and choose Inspect to inspect an element.",
              )}
            </p>
          )
        ) : null}

        {tab === "console" ? (
          <div className="flex min-h-0 flex-1 flex-col gap-2">
            <div className="flex flex-wrap items-center gap-1">
              {CONSOLE_FILTERS.map((filter) => (
                <button
                  key={filter}
                  type="button"
                  aria-pressed={consoleFilter === filter}
                  onClick={() => setConsoleFilter(filter)}
                  className={cn(
                    "rounded-sm border px-1.5 py-0.5 text-[10px] transition-colors",
                    consoleFilter === filter
                      ? "border-accent/50 bg-accent/15 text-accent"
                      : "border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                  )}
                >
                  {filterLabels[filter]}
                </button>
              ))}
              <span className="ml-auto flex items-center gap-1">
                <Button
                  size="sm"
                  variant="secondary"
                  className="h-6 px-2 text-[10px]"
                  disabled={!threadId || errorEntries.length === 0}
                  onClick={handleSendErrors}
                >
                  <Send aria-hidden="true" className="size-3" />
                  {t("Send errors to thread")}
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  className="h-6 px-2 text-[10px]"
                  disabled={clearing || !onClearConsole}
                  onClick={() => void handleClearConsole()}
                >
                  <Trash2 aria-hidden="true" className="size-3" />
                  {t("Clear")}
                </Button>
              </span>
            </div>
            {filteredConsole.length === 0 ? (
              <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-[11px] text-muted-foreground">
                {t("No console messages yet.")}
              </p>
            ) : (
              filteredConsole.map((entry) => {
                const location = entry.url
                  ? `${entry.url}${typeof entry.line === "number" ? `:${entry.line}` : ""}`
                  : "";
                return (
                  <article
                    key={entry.entry_id}
                    data-testid="browser-console-entry"
                    className="flex flex-col gap-1 rounded-md border border-border bg-surface px-2 py-1.5"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <Badge
                        tone={consoleTone(entry.level)}
                        className="px-1.5 py-0 text-[9px] uppercase"
                      >
                        {entry.level}
                      </Badge>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        {clockText(entry.timestamp)}
                      </span>
                      {location ? (
                        <span
                          className="min-w-0 flex-1 truncate font-mono text-[10px] text-muted-foreground"
                          title={location}
                        >
                          {location}
                        </span>
                      ) : null}
                    </div>
                    <p className="break-words font-mono text-[11px] text-foreground/90">
                      {entry.text}
                    </p>
                  </article>
                );
              })
            )}
          </div>
        ) : null}

        {tab === "network" ? (
          networkEntries.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-[11px] text-muted-foreground">
              {t("No network requests captured yet.")}
            </p>
          ) : (
            networkEntries.map((entry) => {
              const headers = Object.entries(entry.redacted_headers ?? {});
              return (
                <article
                  key={entry.request_id}
                  data-testid="browser-network-entry"
                  className="flex flex-col gap-1 rounded-md border border-border bg-surface px-2 py-1.5"
                >
                  <div className="flex items-center gap-1.5">
                    <Badge
                      tone={responseTone(entry.status, entry.failed)}
                      className="px-1.5 py-0 font-mono text-[10px]"
                    >
                      {entry.failed ? "ERR" : (entry.status ?? "—")}
                    </Badge>
                    <Badge
                      tone="info"
                      className="px-1.5 py-0 font-mono text-[10px]"
                    >
                      {entry.method}
                    </Badge>
                    <span
                      className="min-w-0 flex-1 truncate font-mono text-[10px] text-foreground"
                      title={entry.url}
                    >
                      {entry.url}
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[10px] text-muted-foreground">
                    <span>{entry.resource_type || "other"}</span>
                    {entry.duration_ms !== null &&
                    entry.duration_ms !== undefined ? (
                      <span className="font-mono">
                        {durationText(entry.duration_ms)}
                      </span>
                    ) : null}
                    <span className="ml-auto font-mono">
                      {clockText(entry.started_at)}
                    </span>
                  </div>
                  {entry.failure_reason ? (
                    <p className="flex items-center gap-1 text-[10px] text-danger">
                      <AlertTriangle
                        aria-hidden="true"
                        className="size-3 shrink-0"
                      />
                      {entry.failure_reason}
                    </p>
                  ) : null}
                  {headers.length > 0 ? (
                    <div className="flex flex-wrap gap-1">
                      {headers.map(([key, value]) => (
                        <span
                          key={key}
                          className="max-w-56 truncate rounded bg-surface-muted px-1 py-0.5 font-mono text-[9px] text-muted-foreground"
                          title={`${key}: ${value}`}
                        >
                          {key}: {value}
                        </span>
                      ))}
                    </div>
                  ) : null}
                </article>
              );
            })
          )
        ) : null}

        {tab === "audit" ? (
          orderedActions.length === 0 ? (
            <p className="rounded-lg border border-dashed border-border px-3 py-8 text-center text-[11px] text-muted-foreground">
              {t("No audited actions yet.")}
            </p>
          ) : (
            <ol className="flex flex-col gap-2">
              {orderedActions.map((action) => (
                <li
                  key={action.action_id}
                  data-testid="browser-audit-entry"
                  className="flex flex-col gap-1 rounded-md border border-border bg-surface px-2 py-1.5"
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge
                      tone="neutral"
                      className="px-1.5 py-0 font-mono text-[10px]"
                    >
                      {action.action_kind}
                    </Badge>
                    <Badge
                      tone={
                        action.result_status === "ok"
                          ? "success"
                          : action.result_status === "denied" ||
                              action.result_status === "blocked" ||
                              action.result_status === "failed"
                            ? "danger"
                            : "warning"
                      }
                      className="px-1.5 py-0 text-[10px]"
                    >
                      {action.result_status}
                    </Badge>
                    <span className="font-mono text-[10px] text-muted-foreground">
                      {clockText(action.started_at)}
                    </span>
                    <span className="ml-auto truncate text-[10px] text-muted-foreground">
                      {action.actor}
                    </span>
                  </div>
                  {action.origin ? (
                    <p
                      className="truncate font-mono text-[10px] text-muted-foreground"
                      title={action.origin}
                    >
                      {action.origin}
                    </p>
                  ) : null}
                  <p className="text-[10px] text-muted-foreground">
                    {action.tool}
                    {action.approval_id ? ` · ${action.approval_id}` : ""}
                  </p>
                  {action.host_facts.facts.length > 0 ? (
                    <div className="flex flex-wrap gap-1">
                      {action.host_facts.facts.map((fact, index) => (
                        <Badge
                          key={`${action.action_id}-fact-${index}`}
                          tone="neutral"
                          className="px-1.5 py-0 text-[9px]"
                        >
                          {fact}
                        </Badge>
                      ))}
                    </div>
                  ) : null}
                </li>
              ))}
            </ol>
          )
        ) : null}
      </div>

      <footer className="flex shrink-0 items-center gap-2 border-t border-border px-2.5 py-1 text-[10px] text-muted-foreground">
        <span className="truncate">{sessionId ?? "—"}</span>
        <span className="ml-auto font-mono">{Math.round(dockRatio)}%</span>
      </footer>
    </aside>
  );
}
