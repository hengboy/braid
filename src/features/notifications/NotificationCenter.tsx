import type { AttentionEvent, BraidStoreApi } from "@braid/client-runtime";
import { Bell, CheckCheck, Trash2, WifiOff, X } from "lucide-react";
import { type RefObject, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Badge } from "@/components/ui/badge";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { useBraidSlice } from "../../app/use-braid-slice";
import type { HostConnectionStatus } from "../hosts";
import {
  type AttentionHosts,
  type AttentionTarget,
  attentionDetail,
  attentionEventKey,
  attentionKindLabel,
  attentionKindTone,
  resolveAttentionContext,
} from "./attention-view";

export type NotificationCenterProps = {
  /** Shared client store carrying the cross-host attention stream. */
  store: BraidStoreApi;
  /** Display names for hosts the store may not carry a descriptor for. */
  hostNames?: Readonly<Record<string, string>>;
  /** Current connection state per host, used for offline degradation. */
  hostStatuses?: Readonly<Record<string, HostConnectionStatus | undefined>>;
  /** Last attention stream failure, when the caller has one. */
  error?: string | null;
  /** Opens one resolved thread target through the workbench navigation. */
  onOpenThread?: (target: AttentionTarget) => void;
};

const TRIGGER_CLASS =
  "relative inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-pressed:bg-surface-muted aria-pressed:text-foreground";
const ICON_ACTION_CLASS =
  "inline-flex size-6 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

/**
 * Application notification center over the shared `store.attention` stream.
 *
 * The stream itself is owned and deduplicated by `@braid/client-runtime`; this
 * surface only reads `state.attention.events`, follows live arrivals through
 * `store.onAttention`, and keeps its read/cleared markers and local arrival
 * times in component state. Local and remote hosts share the same list.
 */
export function NotificationCenter({
  store,
  hostNames,
  hostStatuses,
  error = null,
  onOpenThread,
}: NotificationCenterProps) {
  const t = useT();
  const events = useBraidSlice(store, (state) => state.attention.events);
  const [open, setOpen] = useState(false);
  const [unreadKeys, setUnreadKeys] = useState<Set<string>>(
    () =>
      new Set(
        store
          .getState()
          .attention.events.map((event) => attentionEventKey(event)),
      ),
  );
  const [clearedKeys, setClearedKeys] = useState<Set<string>>(() => new Set());
  const [arrivals, setArrivals] = useState<Record<string, number>>(() =>
    Object.fromEntries(
      store
        .getState()
        .attention.events.map((event) => [
          attentionEventKey(event),
          Date.now(),
        ]),
    ),
  );
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popupRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const unsubscribe = store.onAttention((event) => {
      const key = attentionEventKey(event);
      const arrivedAt = Date.now();
      setUnreadKeys((current) => {
        if (current.has(key)) {
          return current;
        }
        const next = new Set(current);
        next.add(key);
        return next;
      });
      setArrivals((current) =>
        current[key] === undefined ? { ...current, [key]: arrivedAt } : current,
      );
    });
    return unsubscribe;
  }, [store]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const dismissOutside = (event: PointerEvent) => {
      const node = event.target instanceof Node ? event.target : null;
      if (!node) {
        return;
      }
      if (popupRef.current?.contains(node) === true) {
        return;
      }
      if (triggerRef.current?.contains(node) === true) {
        return;
      }
      setOpen(false);
    };
    document.addEventListener("pointerdown", dismissOutside);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
    };
  }, [open]);

  useEscapeDismiss(open, () => setOpen(false));

  const visible = events.filter(
    (event) => !clearedKeys.has(attentionEventKey(event)),
  );
  const visibleUnread = visible.filter((event) =>
    unreadKeys.has(attentionEventKey(event)),
  ).length;

  const triggerLabel =
    visibleUnread > 0
      ? t("Notifications ({count} unread)", { count: visibleUnread })
      : t("Notifications");

  const markAllRead = () => {
    setUnreadKeys(new Set());
  };

  const clearAll = () => {
    const eventKeys = new Set(events.map((event) => attentionEventKey(event)));
    setClearedKeys(eventKeys);
    setUnreadKeys((current) => {
      const next = new Set<string>();
      for (const key of current) {
        if (!eventKeys.has(key)) {
          next.add(key);
        }
      }
      return next;
    });
  };

  const selectEvent = (
    event: AttentionEvent,
    target: AttentionTarget | null,
  ) => {
    const key = attentionEventKey(event);
    setUnreadKeys((current) => {
      if (!current.has(key)) {
        return current;
      }
      const next = new Set(current);
      next.delete(key);
      return next;
    });
    if (target && onOpenThread) {
      onOpenThread(target);
      setOpen(false);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-testid="notification-center-trigger"
        aria-label={triggerLabel}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={triggerLabel}
        onClick={() => setOpen((current) => !current)}
        className={cn(
          TRIGGER_CLASS,
          open ? "bg-surface-muted text-foreground" : "",
        )}
      >
        <Bell aria-hidden="true" className="size-4" />
        {visibleUnread > 0 ? (
          <span
            data-testid="notification-unread-badge"
            aria-hidden="true"
            className="absolute -top-0.5 -right-0.5 min-w-3 rounded-full bg-accent px-0.5 text-[9px] leading-3 font-semibold text-accent-foreground tabular-nums"
          >
            {visibleUnread > 99 ? "99+" : visibleUnread}
          </span>
        ) : null}
      </button>
      {open
        ? createPortal(
            <NotificationCenterPanel
              popupRef={popupRef}
              store={store}
              events={visible}
              unreadKeys={unreadKeys}
              arrivals={arrivals}
              hostNames={hostNames}
              hostStatuses={hostStatuses}
              error={error}
              onMarkAllRead={markAllRead}
              onClear={clearAll}
              onClose={() => setOpen(false)}
              onSelect={selectEvent}
            />,
            document.body,
          )
        : null}
    </>
  );
}

function NotificationCenterPanel({
  popupRef,
  store,
  events,
  unreadKeys,
  arrivals,
  hostNames,
  hostStatuses,
  error,
  onMarkAllRead,
  onClear,
  onClose,
  onSelect,
}: {
  popupRef: RefObject<HTMLDivElement | null>;
  store: BraidStoreApi;
  events: AttentionEvent[];
  unreadKeys: ReadonlySet<string>;
  arrivals: Readonly<Record<string, number>>;
  hostNames?: Readonly<Record<string, string>>;
  hostStatuses?: Readonly<Record<string, HostConnectionStatus | undefined>>;
  error: string | null;
  onMarkAllRead: () => void;
  onClear: () => void;
  onClose: () => void;
  onSelect: (event: AttentionEvent, target: AttentionTarget | null) => void;
}) {
  const t = useT();
  const hosts = useBraidSlice(store, (state) => state.hosts);
  const unreadCount = events.filter((event) =>
    unreadKeys.has(attentionEventKey(event)),
  ).length;
  const statusRows = Object.entries(hostStatuses ?? {}).filter(
    (entry): entry is [string, HostConnectionStatus] => entry[1] !== undefined,
  );
  const connecting =
    statusRows.length > 0 &&
    statusRows.every(([, status]) => status === "connecting");
  const unavailableHosts = statusRows
    .filter(([, status]) => status !== "connected" && status !== "connecting")
    .map(([hostId]) => hostNames?.[hostId]?.trim() || hostId);
  const unavailable = unavailableHosts.length > 0;
  const ordered = [...events].reverse();

  return (
    <div
      ref={popupRef}
      role="dialog"
      aria-label={t("Notifications")}
      data-testid="notification-center"
      className="fixed bottom-12 left-2 z-40 flex max-h-[480px] w-[min(376px,calc(100vw-16px))] flex-col overflow-hidden rounded-card border border-border-strong bg-surface-raised shadow-2xl"
    >
      <header className="flex shrink-0 items-center justify-between gap-2 border-b border-border px-3 py-2.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <h2 className="text-[11px] font-semibold tracking-wider text-foreground uppercase">
            {t("Notifications")}
          </h2>
          {unreadCount > 0 ? (
            <span
              data-testid="notification-panel-unread"
              className="rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground tabular-nums"
            >
              {t("{count} unread", { count: unreadCount })}
            </span>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            data-testid="notification-mark-read"
            aria-label={t("Mark all read")}
            title={t("Mark all read")}
            disabled={unreadCount === 0}
            onClick={onMarkAllRead}
            className={ICON_ACTION_CLASS}
          >
            <CheckCheck aria-hidden="true" className="size-3.5" />
          </button>
          <button
            type="button"
            data-testid="notification-clear"
            aria-label={t("Clear")}
            title={t("Clear")}
            disabled={events.length === 0}
            onClick={onClear}
            className={ICON_ACTION_CLASS}
          >
            <Trash2 aria-hidden="true" className="size-3.5" />
          </button>
          <button
            type="button"
            data-testid="notification-close"
            aria-label={t("Close notifications")}
            title={t("Close notifications")}
            onClick={onClose}
            className={ICON_ACTION_CLASS}
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </div>
      </header>
      {error ? (
        <div
          role="alert"
          data-testid="notification-error"
          className="mx-1.5 mt-1.5 flex items-start gap-1.5 rounded-md border border-danger/60 bg-danger-surface px-2 py-1 text-[11px] text-danger"
        >
          <WifiOff aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
            {error}
          </span>
        </div>
      ) : null}
      {connecting ? (
        <div
          role="status"
          data-testid="notification-status"
          className="mx-1.5 mt-1.5 rounded-md border border-border bg-surface-muted px-2 py-1.5 text-[11px] text-muted-foreground"
        >
          {t("Connecting — notifications will appear once hosts connect.")}
        </div>
      ) : unavailable ? (
        <div
          role="status"
          data-testid="notification-status"
          className="mx-1.5 mt-1.5 rounded-md border border-warning/40 bg-warning-surface px-2 py-1.5 text-[11px] text-warning"
        >
          {t(
            "Offline — notifications from {hosts} may be delayed until they reconnect.",
            { hosts: unavailableHosts.join(", ") },
          )}
        </div>
      ) : null}
      {ordered.length === 0 ? (
        <div
          data-testid="notification-empty"
          className="flex flex-col items-center gap-1 px-4 py-8 text-center"
        >
          <Bell
            aria-hidden="true"
            className="mb-1 size-5 text-muted-foreground"
          />
          <p className="text-xs font-medium text-foreground">
            {t("No notifications yet.")}
          </p>
          <p className="max-w-[300px] text-[11px] leading-relaxed text-muted-foreground">
            {connecting
              ? t("Connecting to hosts…")
              : unavailable
                ? t(
                    "Notifications are unavailable while hosts are offline or reconnecting.",
                  )
                : t(
                    "Notifications will appear here when the host reports approvals, turn outcomes, background tasks and other attention events.",
                  )}
          </p>
        </div>
      ) : (
        <ul
          data-testid="notification-list"
          className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto p-1.5"
        >
          {ordered.map((event) => (
            <NotificationRow
              key={attentionEventKey(event)}
              event={event}
              unread={unreadKeys.has(attentionEventKey(event))}
              arrivedAt={arrivals[attentionEventKey(event)] ?? Date.now()}
              hosts={hosts}
              hostNames={hostNames}
              onSelect={onSelect}
            />
          ))}
        </ul>
      )}
    </div>
  );
}

function NotificationRow({
  event,
  unread,
  arrivedAt,
  hosts,
  hostNames,
  onSelect,
}: {
  event: AttentionEvent;
  unread: boolean;
  arrivedAt: number;
  hosts: AttentionHosts;
  hostNames?: Readonly<Record<string, string>>;
  onSelect: (event: AttentionEvent, target: AttentionTarget | null) => void;
}) {
  const t = useT();
  const context = resolveAttentionContext(hosts, event, hostNames, t);
  const detail = attentionDetail(event, t);
  const time = new Date(arrivedAt).toLocaleTimeString([], {
    hour: "2-digit",
    minute: "2-digit",
  });
  return (
    <li data-testid="notification-row" data-unread={unread}>
      <button
        type="button"
        onClick={() => onSelect(event, context.target)}
        className={cn(
          "flex w-full items-start gap-2 rounded-md border border-transparent px-2 py-1.5 text-left transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          unread ? "bg-accent/5" : "",
        )}
      >
        <span
          aria-hidden="true"
          className={cn(
            "mt-1.5 size-1.5 shrink-0 rounded-full",
            unread ? "bg-accent" : "bg-transparent",
          )}
        />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex items-center justify-between gap-2">
            <Badge tone={attentionKindTone(event.kind)}>
              {attentionKindLabel(event.kind, t)}
            </Badge>
            <time
              data-testid="notification-time"
              dateTime={new Date(arrivedAt).toISOString()}
              className="shrink-0 text-[10px] text-muted-foreground tabular-nums"
            >
              {time}
            </time>
          </span>
          {detail ? (
            <span className="text-[11px] [overflow-wrap:anywhere] text-muted-foreground">
              {detail}
            </span>
          ) : null}
          <span className="flex flex-wrap items-center gap-x-1.5 text-[10px] text-muted-foreground">
            <span>{context.hostName}</span>
            {context.projectName ? <span>· {context.projectName}</span> : null}
            <span title={event.threadId ?? undefined}>
              ·{" "}
              {context.threadTitle ??
                (event.threadId
                  ? t("Thread unavailable")
                  : t("No linked thread"))}
            </span>
          </span>
        </span>
        {unread ? <span className="sr-only">{t("Unread")}</span> : null}
      </button>
    </li>
  );
}
