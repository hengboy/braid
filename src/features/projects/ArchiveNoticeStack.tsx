import { Archive, Check, ChevronDown, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import {
  type ArchiveNotice,
  type ArchiveNoticeItem,
  UNDO_NOTICE_MS,
} from "@/app/undo";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useI18n } from "@/lib/i18n";

export type ArchiveNoticeStackProps = {
  notice: ArchiveNotice;
  onUndoAll: () => void;
  onUndoItem: (threadId: string) => void;
  onToggleExpanded: () => void;
  onCollapse: () => void;
};

const CARD_SHADOW = "shadow-[0_10px_28px_-12px_rgba(0,0,0,0.45)]";
const BUTTON_BASE_CLASS =
  "inline-flex items-center justify-center gap-1 transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none";
const COLLAPSED_UNDO_CLASS = `${BUTTON_BASE_CLASS} h-7 shrink-0 rounded-lg bg-accent/15 px-2.5 text-[11.5px] font-semibold text-accent hover:bg-accent/25 disabled:opacity-60`;
const HEADER_BUTTON_CLASS = `${BUTTON_BASE_CLASS} h-[26px] rounded-[7px] px-2 text-[10.5px] font-semibold`;
const HEADER_UNDO_ALL_CLASS = `${HEADER_BUTTON_CLASS} bg-accent/15 text-accent hover:bg-accent/25 disabled:opacity-60`;
const HEADER_COLLAPSE_CLASS = `${HEADER_BUTTON_CLASS} bg-foreground/[0.055] text-foreground/70 hover:bg-foreground/10 hover:text-foreground`;
const ROW_UNDO_CLASS = `${BUTTON_BASE_CLASS} h-[25px] shrink-0 rounded-[7px] bg-foreground/[0.06] px-2 text-[10.5px] font-semibold text-accent hover:bg-accent/15 disabled:opacity-50`;

/** Shortens one title to the code-point budget, spending the last on an ellipsis. */
function truncate(text: string, max: number): string {
  const points = Array.from(text);
  if (points.length <= max) {
    return text;
  }
  return `${points.slice(0, max - 1).join("")}…`;
}

function archivedTitle(
  items: readonly ArchiveNoticeItem[],
  t: ReturnType<typeof useI18n>["t"],
): string {
  const count = items.length;
  return count === 1
    ? t("{summary} {count} thread", { summary: t("Archived"), count })
    : t("{summary} {count} threads", { summary: t("Archived"), count });
}

/** Ghost cards sit behind the main card; one archived thread needs none. */
function ghostLayerCount(count: number): number {
  if (count <= 1) {
    return 0;
  }
  return count === 2 ? 1 : 2;
}

function GhostLayers({ count }: { count: number }) {
  if (count === 0) {
    return null;
  }
  return (
    <>
      {count >= 2 ? (
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-4 top-0 h-16 origin-bottom scale-[.94] rounded-[14px] border border-border bg-surface-muted opacity-60 transition-transform duration-200 group-hover:-translate-y-1"
        >
          <span className="mx-auto mt-1.5 block h-0.5 w-6 rounded-full bg-border-strong" />
        </div>
      ) : null}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-x-2 top-2.5 h-16 origin-bottom scale-[.97] rounded-[14px] border border-border bg-surface-muted opacity-85 transition-transform duration-200 group-hover:-translate-y-0.5"
      >
        <span className="mx-auto mt-1.5 block h-0.5 w-6 rounded-full bg-border-strong" />
      </div>
    </>
  );
}

/**
 * Stacked archive notice shown above the sidebar footer. It renders the
 * collapsed card stack, the loading card while archive commands are awaiting
 * the host, the expanded per-row undo list, and the short confirmation card.
 */
export function ArchiveNoticeStack({
  notice,
  onUndoAll,
  onUndoItem,
  onToggleExpanded,
  onCollapse,
}: ArchiveNoticeStackProps) {
  const { language, t } = useI18n();
  const { items, pending, confirmation } = notice;
  const undoing = notice.undoing;
  const activeExpiresAt =
    confirmation === null && pending.length === 0 && items.length > 0
      ? notice.expiresAt
      : null;
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (activeExpiresAt === null) {
      return;
    }
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 100);
    return () => clearInterval(timer);
  }, [activeExpiresAt]);

  const expandedView =
    notice.expanded &&
    items.length > 0 &&
    pending.length === 0 &&
    confirmation === null;

  useEscapeDismiss(expandedView, () => onCollapse());

  const remaining = notice.expiresAt !== null ? notice.expiresAt - now : 0;
  const progress =
    notice.expiresAt === null
      ? 0
      : Math.max(0, Math.min(100, (remaining / UNDO_NOTICE_MS) * 100));

  if (pending.length > 0) {
    const count = pending.length;
    const layers = ghostLayerCount(items.length + pending.length);
    const title =
      count === 1
        ? t("Archiving {count} thread…", { count })
        : t("Archiving {count} threads…", { count });
    const subtitle = t("Waiting for the host to confirm “{title}”", {
      title: truncate(pending[0].title, 18),
    });
    return (
      <div
        data-archive-notice=""
        role="status"
        className={`group pointer-events-auto relative${
          layers > 0 ? " pt-[26px]" : ""
        }`}
      >
        <GhostLayers count={layers} />
        <div
          className={`relative overflow-hidden rounded-[14px] border border-border bg-surface-raised ${CARD_SHADOW}`}
        >
          <div className="flex min-h-16 items-center gap-2 px-2.5 py-2.5">
            <span className="flex size-8 shrink-0 items-center justify-center rounded-[10px] bg-accent/15 text-accent">
              <RefreshCw aria-hidden="true" className="size-4 animate-spin" />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate text-[12.5px] font-semibold text-foreground">
                {title}
              </span>
              <span className="mt-0.5 block truncate text-[10.5px] text-muted-foreground">
                {subtitle}
              </span>
            </span>
          </div>
        </div>
      </div>
    );
  }

  if (confirmation !== null && items.length === 0) {
    let subtitle = "";
    if (confirmation.items.length === 1) {
      const item = confirmation.items[0];
      const title = truncate(item.title, 15);
      subtitle = item.projectName
        ? t("“{title}” moved back to {project}", {
            title,
            project: item.projectName,
          })
        : t("“{title}” moved back to its project", { title });
    } else if (confirmation.items.length > 1) {
      subtitle = t("{count} conversations moved back to their projects", {
        count: confirmation.items.length,
      });
    }
    return (
      <div data-archive-notice="" role="status" className="pointer-events-auto">
        <div
          className={`overflow-hidden rounded-[14px] border border-border bg-surface-raised ${CARD_SHADOW}`}
        >
          <div className="flex min-h-16 items-center gap-2 px-2.5 py-2.5">
            <span className="flex size-8 shrink-0 items-center justify-center rounded-[10px] bg-success-surface text-success">
              <Check aria-hidden="true" className="size-4" />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate text-[12.5px] font-semibold text-foreground">
                {t("Archive undone")}
              </span>
              <span className="mt-0.5 block truncate text-[10.5px] text-muted-foreground">
                {subtitle}
              </span>
            </span>
          </div>
        </div>
      </div>
    );
  }

  if (items.length === 0) {
    return null;
  }

  const title = archivedTitle(items, t);

  if (expandedView) {
    return (
      <div
        data-archive-notice=""
        role="status"
        className="pointer-events-auto relative"
      >
        <div
          className={`overflow-hidden rounded-[14px] border border-border bg-surface-raised ${CARD_SHADOW}`}
        >
          <div className="px-2.5 pb-2 pt-2">
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-[12.5px] font-semibold text-foreground">
                {title}
              </span>
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  onClick={onUndoAll}
                  disabled={undoing !== null}
                  className={HEADER_UNDO_ALL_CLASS}
                >
                  {undoing === "all" ? (
                    <>
                      <RefreshCw
                        aria-hidden="true"
                        className="size-3 animate-spin"
                      />
                      {t("Undoing…")}
                    </>
                  ) : (
                    t("Undo all")
                  )}
                </button>
                <button
                  type="button"
                  onClick={onCollapse}
                  aria-label={t("Collapse archived list")}
                  className={HEADER_COLLAPSE_CLASS}
                >
                  <ChevronDown aria-hidden="true" className="size-3" />
                  {t("Collapse")}
                </button>
              </div>
            </div>
            <div className="mt-1.5 h-[3px] w-full overflow-hidden rounded-full bg-surface-muted">
              <div
                data-archive-progress=""
                className="h-full rounded-full bg-accent transition-[width] duration-100 ease-linear"
                style={{ width: `${progress}%` }}
              />
            </div>
          </div>
          <ul
            data-archive-list=""
            aria-label={t("Archived conversations")}
            className="m-0 max-h-[138px] list-none divide-y divide-border overflow-y-auto overscroll-contain border-t border-border p-0"
          >
            {items.map((item) => {
              const rowUndoing =
                Array.isArray(undoing) && undoing.includes(item.threadId);
              return (
                <li
                  key={item.threadId}
                  data-archive-row={item.threadId}
                  className="flex min-h-[42px] items-center gap-2 px-2.5 py-1.5"
                >
                  <span className="flex size-6 shrink-0 items-center justify-center rounded-md bg-accent/15 text-accent">
                    <Archive aria-hidden="true" className="size-3" />
                  </span>
                  <span className="min-w-0 flex-1 truncate text-[12px] text-foreground">
                    {item.title}
                  </span>
                  <button
                    type="button"
                    onClick={() => onUndoItem(item.threadId)}
                    aria-label={t("Undo archive of “{title}”", {
                      title: item.title,
                    })}
                    disabled={undoing !== null}
                    className={ROW_UNDO_CLASS}
                  >
                    {rowUndoing ? (
                      <>
                        <RefreshCw
                          aria-hidden="true"
                          className="size-3 animate-spin"
                        />
                        {t("Undoing…")}
                      </>
                    ) : (
                      t("Undo")
                    )}
                  </button>
                </li>
              );
            })}
          </ul>
          {items.length > 3 ? (
            <div className="flex h-6 items-center justify-between gap-2 border-t border-border px-2.5 text-[10.5px] text-muted-foreground">
              <span className="truncate">
                {t("{count} archived · list shows about 3 rows", {
                  count: items.length,
                })}
              </span>
              <span className="shrink-0">{t("Scroll to see all")}</span>
            </div>
          ) : null}
        </div>
      </div>
    );
  }

  let subtitle: string;
  if (items.length === 1) {
    subtitle = t("{title} · Undo within {seconds}s", {
      title: truncate(items[0].title, 15),
      seconds: Math.round(UNDO_NOTICE_MS / 1_000),
    });
  } else {
    const names = [
      ...new Set(items.map((item) => item.projectName).filter(Boolean)),
    ];
    const projects =
      names.length === 0
        ? title
        : `${names.slice(0, 2).join(language === "zh" ? "、" : ", ")}${
            names.length > 2 ? (language === "zh" ? " 等" : "…") : ""
          }`;
    subtitle = t("{projects} · Undo within {seconds}s", {
      projects,
      seconds: Math.round(UNDO_NOTICE_MS / 1_000),
    });
  }

  const layers = ghostLayerCount(items.length);
  return (
    <div
      data-archive-notice=""
      role="status"
      className={`group pointer-events-auto relative${
        layers > 0 ? " pt-[26px]" : ""
      }`}
    >
      <GhostLayers count={layers} />
      <div
        className={`relative overflow-hidden rounded-[14px] border border-border bg-surface-raised ${CARD_SHADOW}`}
      >
        <div className="flex min-h-16 items-center gap-2 px-2.5 py-2.5">
          <button
            type="button"
            onClick={onToggleExpanded}
            aria-label={t("Click to expand archived list")}
            aria-expanded={false}
            disabled={undoing !== null}
            className="flex min-w-0 flex-1 items-center gap-2 rounded-lg text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:pointer-events-none disabled:opacity-60"
          >
            <span className="flex size-8 shrink-0 items-center justify-center rounded-[10px] bg-accent/15 text-accent">
              <Archive aria-hidden="true" className="size-4" />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate text-[12.5px] font-semibold text-foreground">
                {title}
              </span>
              <span className="mt-0.5 block truncate text-[10.5px] text-muted-foreground">
                {subtitle}
              </span>
            </span>
            <ChevronDown
              aria-hidden="true"
              className="size-3.5 shrink-0 rotate-180 text-muted-foreground"
            />
          </button>
          <button
            type="button"
            onClick={onUndoAll}
            disabled={undoing !== null}
            className={COLLAPSED_UNDO_CLASS}
          >
            {undoing !== null ? (
              <>
                <RefreshCw aria-hidden="true" className="size-3 animate-spin" />
                {t("Undoing…")}
              </>
            ) : (
              t("Undo")
            )}
          </button>
        </div>
        <div className="h-0.5 w-full overflow-hidden bg-surface-muted">
          <div
            data-archive-progress=""
            className="h-full bg-accent transition-[width] duration-100 ease-linear"
            style={{ width: `${progress}%` }}
          />
        </div>
      </div>
    </div>
  );
}
