import type { Turn } from "@braid/protocol-ts";
import { Paperclip } from "lucide-react";
import {
  type WheelEvent as ReactWheelEvent,
  type RefObject,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { PreviewCard } from "@/components/ui/preview-card";
import { useT } from "@/lib/i18n";
import { forwardVerticalWheel } from "./wheelScroll";

export type UserInputHistoryRailProps = {
  /** Committed turns of the selected thread, in conversation order. */
  turns: Turn[];
  /**
   * Timeline scroll element the strip mirrors. The rail owns its own
   * subscription so a scroll re-renders this strip only, never the
   * conversation.
   */
  scrollRef: RefObject<HTMLElement | null>;
  /** Conversation identity; a new value re-reads visibility after a switch. */
  resetKey?: string;
  /** Scrolls the timeline to the selected user message. */
  onSelect: (turnId: string) => void;
};

/** Compact time label for one user message. */
function formatMessageTime(createdAt: number): string | null {
  if (!Number.isFinite(createdAt) || createdAt <= 0) {
    return null;
  }
  const date = new Date(createdAt);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  return date.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/**
 * Prompts whose own user bubble overlaps the timeline viewport, in DOM order.
 * Reading the real rects keeps wrapped, collapsed and attachment-bearing
 * prompts exact; a zero-height viewport (first paint or a test environment)
 * reports nothing visible rather than guessing.
 */
function readVisiblePromptTurnIds(element: HTMLElement | null): string[] {
  if (!element) {
    return [];
  }
  const viewport = element.getBoundingClientRect();
  if (viewport.height === 0) {
    return [];
  }
  const ids: string[] = [];
  const prompts = element.querySelectorAll<HTMLElement>(
    "[data-prompt-turn-id]",
  );
  prompts.forEach((prompt) => {
    const rect = prompt.getBoundingClientRect();
    const turnId = prompt.dataset.promptTurnId;
    if (
      turnId &&
      rect.height > 0 &&
      rect.top < viewport.bottom &&
      rect.bottom > viewport.top
    ) {
      ids.push(turnId);
    }
  });
  return ids;
}

function sameTurnIds(left: readonly string[], right: readonly string[]) {
  return (
    left.length === right.length &&
    left.every((turnId, index) => turnId === right[index])
  );
}

export function UserInputHistoryRail({
  turns,
  scrollRef,
  resetKey,
  onSelect,
}: UserInputHistoryRailProps) {
  const t = useT();
  const messages = useMemo(
    () =>
      turns.filter(
        (turn) => turn.status !== "queued" && turn.rolled_back_at == null,
      ),
    [turns],
  );
  const messagesRef = useRef(messages);
  messagesRef.current = messages;
  const navRef = useRef<HTMLElement | null>(null);
  const dotRefs = useRef<(HTMLButtonElement | null)[]>([]);
  /** Committed prompts whose own bubble overlaps the timeline viewport. */
  const [visibleTurnIds, setVisibleTurnIds] = useState<string[]>([]);

  const syncVisiblePrompts = useCallback(() => {
    const next = readVisiblePromptTurnIds(scrollRef.current);
    setVisibleTurnIds((current) =>
      sameTurnIds(current, next) ? current : next,
    );
  }, [scrollRef]);

  // Subscribe to the timeline scroller itself. A reader who scrolls the
  // conversation updates only this strip; the timeline never re-renders for it.
  useEffect(() => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    let frame: number | null = null;
    const cancelFrame = () => {
      if (frame === null) {
        return;
      }
      if (typeof window.cancelAnimationFrame === "function") {
        window.cancelAnimationFrame(frame);
      } else {
        window.clearTimeout(frame);
      }
      frame = null;
    };
    const scheduleFrame = (callback: () => void) => {
      if (frame !== null) {
        return;
      }
      frame =
        typeof window.requestAnimationFrame === "function"
          ? window.requestAnimationFrame(() => {
              frame = null;
              callback();
            })
          : window.setTimeout(() => {
              frame = null;
              callback();
            }, 0);
    };

    // Browsers with IntersectionObserver derive visible prompts from
    // intersection entries and mounted-prompt changes instead of reading rects
    // on every scroll frame. The geometry path below stays for environments
    // without IntersectionObserver (jsdom, older webviews).
    if (typeof IntersectionObserver === "function") {
      const observed = new Map<Element, string>();
      const visibleNodes = new Set<Element>();
      const publishVisibleTurnIds = () => {
        const visible = new Set<string>();
        for (const [node, turnId] of observed) {
          if (visibleNodes.has(node)) {
            visible.add(turnId);
          }
        }
        // Keep the id list in conversation order so a virtualized row that
        // unmounts and remounts never reorders it and churns state.
        const next: string[] = [];
        const seen = new Set<string>();
        for (const turn of messagesRef.current) {
          if (visible.has(turn.turn_id) && !seen.has(turn.turn_id)) {
            seen.add(turn.turn_id);
            next.push(turn.turn_id);
          }
        }
        setVisibleTurnIds((current) =>
          sameTurnIds(current, next) ? current : next,
        );
      };
      const observer = new IntersectionObserver(
        (entries) => {
          for (const entry of entries) {
            if (!observed.has(entry.target)) {
              continue;
            }
            if (entry.isIntersecting) {
              visibleNodes.add(entry.target);
            } else {
              visibleNodes.delete(entry.target);
            }
          }
          publishVisibleTurnIds();
        },
        { root: element },
      );
      const refreshObservedPrompts = () => {
        const mounted = new Set<Element>(
          element.querySelectorAll("[data-prompt-turn-id]"),
        );
        for (const node of observed.keys()) {
          if (!mounted.has(node)) {
            observer.unobserve(node);
            observed.delete(node);
            visibleNodes.delete(node);
          }
        }
        for (const node of mounted) {
          if (observed.has(node)) {
            continue;
          }
          const turnId = (node as HTMLElement).dataset.promptTurnId;
          if (!turnId) {
            continue;
          }
          observed.set(node, turnId);
          observer.observe(node);
        }
        publishVisibleTurnIds();
      };
      refreshObservedPrompts();
      // Virtualized rows mount and unmount as the reader scrolls; re-observe
      // the prompt nodes under a changed subtree and drop the ones that left.
      const mutations = new MutationObserver((records) => {
        const touchesPrompts = records.some((record) => {
          for (const node of [...record.addedNodes, ...record.removedNodes]) {
            if (!(node instanceof Element)) {
              continue;
            }
            if (
              node.matches("[data-prompt-turn-id]") ||
              node.querySelector("[data-prompt-turn-id]") !== null
            ) {
              return true;
            }
          }
          return false;
        });
        if (touchesPrompts) {
          scheduleFrame(refreshObservedPrompts);
        }
      });
      mutations.observe(element, { childList: true, subtree: true });
      return () => {
        mutations.disconnect();
        observer.disconnect();
        cancelFrame();
      };
    }

    const schedule = () => scheduleFrame(syncVisiblePrompts);
    syncVisiblePrompts();
    element.addEventListener("scroll", schedule, { passive: true });
    // Row measurement and appended turns move the prompts under a static scroll
    // offset, so re-read when the scroller or its content changes size.
    const observer =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(schedule);
    observer?.observe(element);
    const content = element.firstElementChild;
    if (content) {
      observer?.observe(content);
    }
    return () => {
      element.removeEventListener("scroll", schedule);
      cancelFrame();
      observer?.disconnect();
    };
  }, [scrollRef, syncVisiblePrompts]);

  // A conversation switch or a new committed turn changes which dots exist;
  // re-read once after that commit. Scroll and measurement bursts are already
  // covered by the subscription above.
  useEffect(() => {
    syncVisiblePrompts();
  }, [resetKey, turns.length, syncVisiblePrompts]);

  /** Deepest visible prompt: the dot the strip keeps in its own view. */
  const lastVisibleIndex = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const turn = messages[index];
      if (turn && visibleTurnIds.includes(turn.turn_id)) {
        return index;
      }
    }
    return -1;
  }, [messages, visibleTurnIds]);

  // The strip is its own scroll area, so the last visible dot that scrolled out
  // of it is brought back into view without moving the conversation itself.
  useEffect(() => {
    if (lastVisibleIndex < 0) {
      return;
    }
    const nav = navRef.current;
    const dot = dotRefs.current[lastVisibleIndex];
    if (!nav || !dot) {
      return;
    }
    const navRect = nav.getBoundingClientRect();
    const dotRect = dot.getBoundingClientRect();
    if (dotRect.top < navRect.top) {
      nav.scrollTop -= navRect.top - dotRect.top;
    } else if (dotRect.bottom > navRect.bottom) {
      nav.scrollTop += dotRect.bottom - navRect.bottom;
    }
  }, [lastVisibleIndex]);

  const handleWheel = (event: ReactWheelEvent<HTMLElement>) => {
    const nav = navRef.current;
    if (!nav || event.ctrlKey || event.deltaY === 0) {
      return;
    }
    const canScrollRail =
      (event.deltaY < 0 && nav.scrollTop > 0) ||
      (event.deltaY > 0 &&
        nav.scrollTop + nav.clientHeight < nav.scrollHeight - 1);
    if (!canScrollRail) {
      forwardVerticalWheel(event, scrollRef.current);
    }
  };

  if (messages.length === 0) {
    return null;
  }

  const soleMessage = messages.length === 1 ? messages[0] : undefined;
  if (soleMessage && visibleTurnIds.includes(soleMessage.turn_id)) {
    // Keeping the gutter width stops the timeline from reflowing the only
    // prompt, which would otherwise flip its own visibility back and forth.
    return <div className="w-8 shrink-0" aria-hidden="true" />;
  }

  return (
    <nav
      ref={navRef}
      aria-label={t("User message history")}
      data-testid="user-input-history-rail"
      className="history-rail flex w-8 shrink-0 flex-col overflow-y-auto py-4"
      onWheel={handleWheel}
    >
      <div className="history-rail-inner">
        {messages.map((turn, index) => {
          const text = turn.user_message.text.trim();
          const reply = turn.assistant_message?.trim() ?? "";
          const attachments = turn.user_message.attachments.length;
          const time = formatMessageTime(turn.created_at);
          const active = visibleTurnIds.includes(turn.turn_id);
          return (
            <PreviewCard
              key={turn.turn_id}
              side="right"
              align="center"
              sideOffset={8}
              delay={120}
              closeDelay={60}
              className="w-72"
              content={
                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between gap-2">
                    <span
                      data-preview-index
                      className={
                        active
                          ? "inline-flex items-center rounded-[5px] border border-accent/40 bg-accent/18 px-1.5 py-px font-mono text-3xs font-semibold text-accent"
                          : "inline-flex items-center rounded-[5px] border border-border/75 bg-surface-muted px-1.5 py-px font-mono text-3xs font-semibold text-muted-foreground"
                      }
                    >
                      #{String(index + 1).padStart(2, "0")}
                    </span>
                    {time ? (
                      <span className="text-2xs tabular-nums text-muted-foreground/85">
                        {time}
                      </span>
                    ) : null}
                  </div>
                  <p className="line-clamp-3 whitespace-pre-wrap break-words font-medium text-xs leading-relaxed text-foreground">
                    {text || t("Attachment-only message")}
                  </p>
                  {reply ? (
                    <p className="line-clamp-2 whitespace-pre-wrap break-words border-l-2 border-border-strong/75 pl-2.5 text-xs text-muted-foreground">
                      {reply}
                    </p>
                  ) : null}
                  {attachments > 0 ? (
                    <span className="inline-flex w-fit items-center gap-1 rounded-full border border-border/80 bg-surface-muted px-2 py-0.5 text-2xs text-muted-foreground">
                      <Paperclip
                        aria-hidden="true"
                        className="size-3 shrink-0"
                      />
                      {attachments === 1
                        ? t("{count} attachment", { count: attachments })
                        : t("{count} attachments", { count: attachments })}
                    </span>
                  ) : null}
                </div>
              }
            >
              <button
                type="button"
                ref={(node) => {
                  dotRefs.current[index] = node;
                }}
                aria-current={active ? "true" : undefined}
                aria-label={t("Jump to message {index}", { index: index + 1 })}
                data-user-turn-id={turn.turn_id}
                data-active={active ? "true" : undefined}
                data-muted={active ? undefined : "true"}
                onClick={() => onSelect(turn.turn_id)}
                className="rail-dot-btn"
              >
                <span aria-hidden="true" className="rail-indicator" />
              </button>
            </PreviewCard>
          );
        })}
      </div>
    </nav>
  );
}
