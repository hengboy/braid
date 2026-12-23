import type { BrowserSession } from "@braid/protocol-ts";
import {
  Globe,
  Layers,
  Plus,
  ShieldCheck,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { BrowserTabScope } from "../BrowserToolbar";

const iconButtonClass =
  "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-40";

export function browserSessionLabel(session: BrowserSession): string {
  const title = session.title?.trim();
  if (title && title.toLowerCase() !== "about:blank") {
    return title;
  }
  try {
    const parsed = new URL(session.url);
    return parsed.hostname || "New Tab";
  } catch {
    return "New Tab";
  }
}

function TabFavicon({
  faviconUrl,
  loading,
}: {
  faviconUrl?: string | null;
  loading: boolean;
}) {
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  if (loading) {
    return <Spinner size="sm" className="shrink-0" />;
  }
  if (faviconUrl && failedUrl !== faviconUrl) {
    return (
      <img
        src={faviconUrl}
        alt=""
        aria-hidden="true"
        data-testid="browser-tab-favicon"
        className="size-3.5 shrink-0 rounded-xs object-contain"
        onError={() => setFailedUrl(faviconUrl)}
      />
    );
  }
  return <Globe aria-hidden="true" className="size-3 shrink-0 opacity-70" />;
}

export type BrowserTabStripProps = {
  spaceName: string;
  sessions: BrowserSession[];
  activeSessionId: string | null;
  activeLoading?: boolean;
  tabScope: BrowserTabScope;
  onToggleTabScope: () => void;
  onActivateSession: (sessionId: string) => void;
  onCloseSession: (sessionId: string) => void;
  onNewSession: () => void;
  onToggleMute?: (sessionId: string, nextMuted: boolean) => void;
  agentSessionIds?: ReadonlySet<string>;
  attentionSessionIds?: ReadonlySet<string>;
};

/**
 * Browser session tab strip: Space isolation badge, thread/project scope toggle,
 * horizontally scrollable tabs with favicon, loading indicator, attention dot,
 * owner badge, mute toggle, middle-click close (non-sole tabs) and new-tab CTA.
 */
export function BrowserTabStrip({
  spaceName,
  sessions,
  activeSessionId,
  activeLoading = false,
  tabScope,
  onToggleTabScope,
  onActivateSession,
  onCloseSession,
  onNewSession,
  onToggleMute,
  agentSessionIds,
  attentionSessionIds,
}: BrowserTabStripProps) {
  const t = useT();
  const middleClosedRef = useRef<string | null>(null);

  const canMiddleClose = sessions.length > 1;

  return (
    <div className="flex min-w-0 items-center gap-1.5">
      <div
        className="flex min-w-0 max-w-44 shrink-0 items-center gap-1 rounded-md border border-success/25 bg-success-surface/50 px-1.5 py-0.5 text-[11px]"
        title={`项目隔离 Space：${spaceName}（独立 Profile，登录态不跨项目共享）`}
      >
        <ShieldCheck
          aria-hidden="true"
          className="size-3.5 shrink-0 text-success"
        />
        <span className="truncate font-medium text-foreground">
          {spaceName}
        </span>
        <Badge
          tone="success"
          className="shrink-0 px-1.5 py-0 text-[10px] leading-4"
        >
          隔离
        </Badge>
      </div>

      <button
        type="button"
        data-testid="browser-tab-scope"
        aria-label={
          tabScope === "thread"
            ? t("Show all project tabs")
            : t("Show current thread tabs")
        }
        title={
          tabScope === "thread"
            ? t("Show all project tabs")
            : t("Show current thread tabs")
        }
        aria-pressed={tabScope === "project"}
        onClick={onToggleTabScope}
        className={cn(
          iconButtonClass,
          tabScope === "project" && "bg-surface-muted text-foreground",
        )}
      >
        <Layers aria-hidden="true" className="size-4" />
      </button>

      <div
        role="tablist"
        aria-label="Browser tabs"
        className="chat-code-scroll flex min-w-0 flex-1 items-center gap-1 overflow-x-auto"
      >
        {sessions.map((session) => {
          const active = session.session_id === activeSessionId;
          const rawLabel = browserSessionLabel(session);
          const displayLabel = rawLabel === "New Tab" ? t("New Tab") : rawLabel;
          const ownerIsAgent =
            agentSessionIds?.has(session.session_id) ?? false;
          const needsAttention =
            (attentionSessionIds?.has(session.session_id) ?? false) ||
            session.status === "waiting_human";
          const tabLoading =
            Boolean(session.loading) || (active && activeLoading);
          const muted = Boolean(session.muted);
          const muteLabel = muted
            ? t("Unmute tab {label}", { label: displayLabel })
            : t("Mute tab {label}", { label: displayLabel });

          return (
            <div
              key={session.session_id}
              data-browser-tab-id={session.session_id}
              className={cn(
                "group/tab flex max-w-52 shrink-0 items-center gap-0.5 rounded-md border transition-colors",
                active
                  ? "border-border-strong bg-surface-raised text-foreground shadow-xs"
                  : "border-transparent text-muted-foreground hover:bg-surface-muted/70 hover:text-foreground",
              )}
            >
              <button
                type="button"
                role="tab"
                aria-selected={active}
                title={session.url || displayLabel}
                className={cn(
                  "flex min-w-0 items-center gap-1 rounded-l-md py-0.5 pr-1 pl-1.5 text-[11px]",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                  active && "font-medium",
                )}
                onMouseDown={(event) => {
                  if (event.button === 1 && canMiddleClose) {
                    event.preventDefault();
                    middleClosedRef.current = session.session_id;
                    onCloseSession(session.session_id);
                  }
                }}
                onAuxClick={(event) => {
                  if (event.button !== 1 || !canMiddleClose) {
                    return;
                  }
                  event.preventDefault();
                  if (middleClosedRef.current === session.session_id) {
                    middleClosedRef.current = null;
                    return;
                  }
                  onCloseSession(session.session_id);
                }}
                onClick={() => onActivateSession(session.session_id)}
              >
                <TabFavicon
                  faviconUrl={session.favicon_url}
                  loading={tabLoading}
                />
                <span className="max-w-28 truncate">{displayLabel}</span>
                {needsAttention ? (
                  <span
                    aria-hidden="true"
                    data-testid={`browser-tab-attention-${session.session_id}`}
                    title={t("Needs attention")}
                    className="size-1.5 shrink-0 rounded-full bg-warning"
                  />
                ) : null}
                <span
                  aria-hidden="true"
                  className={cn(
                    "shrink-0 rounded-sm px-1 text-[9px] leading-4 font-medium",
                    ownerIsAgent
                      ? "bg-accent/15 text-accent"
                      : "bg-surface-muted text-muted-foreground",
                  )}
                >
                  {ownerIsAgent ? t("Agent") : t("You")}
                </span>
              </button>

              {onToggleMute ? (
                <button
                  type="button"
                  aria-label={muteLabel}
                  title={muteLabel}
                  aria-pressed={muted}
                  className={cn(
                    "flex size-4 shrink-0 items-center justify-center rounded-sm transition-colors",
                    "hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent",
                    muted
                      ? "text-warning opacity-100"
                      : active
                        ? "text-muted-foreground opacity-70"
                        : "text-muted-foreground opacity-45 group-hover/tab:opacity-100",
                  )}
                  onMouseDown={(event) => {
                    if (event.button === 1) {
                      event.stopPropagation();
                    }
                  }}
                  onClick={(event) => {
                    event.stopPropagation();
                    onToggleMute(session.session_id, !muted);
                  }}
                >
                  {muted ? (
                    <VolumeX aria-hidden="true" className="size-3" />
                  ) : (
                    <Volume2 aria-hidden="true" className="size-3" />
                  )}
                </button>
              ) : null}

              <button
                type="button"
                aria-label={`Close tab ${displayLabel}`}
                title={`Close tab ${displayLabel}`}
                className={cn(
                  "mr-0.5 flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors",
                  "hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-accent",
                  active
                    ? "opacity-80"
                    : "opacity-55 group-hover/tab:opacity-100",
                )}
                onMouseDown={(event) => {
                  if (event.button === 1) {
                    event.stopPropagation();
                  }
                }}
                onClick={(event) => {
                  event.stopPropagation();
                  onCloseSession(session.session_id);
                }}
              >
                <X aria-hidden="true" className="size-3" />
              </button>
            </div>
          );
        })}

        <button
          type="button"
          aria-label={t("New tab")}
          title={t("New tab")}
          onClick={onNewSession}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
        >
          <Plus aria-hidden="true" className="size-3.5" />
        </button>
      </div>
    </div>
  );
}
