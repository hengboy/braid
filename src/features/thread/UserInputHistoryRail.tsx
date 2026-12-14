import type { Turn } from "@braid/protocol-ts";
import { useEffect, useMemo, useRef } from "react";
import { PreviewCard } from "@/components/ui/preview-card";
import { cn } from "@/lib/utils";

export type UserInputHistoryRailProps = {
  /** Committed turns of the selected thread, in conversation order. */
  turns: Turn[];
  /**
   * Turns whose own prompt bubble overlaps the timeline viewport. Every listed
   * turn keeps the strongest dot style at once; an empty list mutes the whole
   * strip, so a full-screen reply leaves no dot highlighted.
   */
  visibleTurnIds: readonly string[];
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
 * Vertical quick-navigation strip for the thread's user messages. One dot per
 * committed prompt sits beside the sidebar; every dot whose prompt bubble
 * overlaps the timeline viewport keeps the strongest contrast while the rest
 * stay muted until hovered or focused. Hovering a dot previews the prompt and
 * the start of the agent reply, and selecting it scrolls the virtualized
 * timeline to that turn. A thread with a single committed prompt hides its dots
 * while that prompt is on screen, keeping an empty gutter so the timeline keeps
 * its width.
 */
export function UserInputHistoryRail({
  turns,
  visibleTurnIds,
  onSelect,
}: UserInputHistoryRailProps) {
  const messages = useMemo(
    () =>
      turns.filter(
        (turn) => turn.status !== "queued" && turn.rolled_back_at == null,
      ),
    [turns],
  );
  const navRef = useRef<HTMLElement | null>(null);
  const dotRefs = useRef<(HTMLButtonElement | null)[]>([]);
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
      aria-label="User message history"
      data-testid="user-input-history-rail"
      className="flex w-8 shrink-0 flex-col overflow-y-auto py-3"
    >
      <div className="m-auto flex flex-col items-center gap-1">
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
                <div className="flex flex-col gap-1.5">
                  {time ? (
                    <span className="text-[11px] text-muted-foreground">
                      {time}
                    </span>
                  ) : null}
                  <p className="line-clamp-3 whitespace-pre-wrap break-words text-xs leading-relaxed text-foreground">
                    {text || "Attachment-only message"}
                  </p>
                  {reply ? (
                    <p className="line-clamp-3 whitespace-pre-wrap break-words text-xs leading-relaxed text-muted-foreground">
                      {reply}
                    </p>
                  ) : null}
                  {attachments > 0 ? (
                    <span className="text-[11px] text-muted-foreground">
                      {attachments}{" "}
                      {attachments === 1 ? "attachment" : "attachments"}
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
                aria-label={`Jump to message ${index + 1}`}
                data-user-turn-id={turn.turn_id}
                data-active={active ? "true" : undefined}
                data-muted={active ? undefined : "true"}
                onClick={() => onSelect(turn.turn_id)}
                className="group/dot flex size-4 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                <span
                  aria-hidden="true"
                  className={cn(
                    "rounded-full transition-[background-color,opacity]",
                    active
                      ? "size-2.5 bg-muted-foreground"
                      : "size-2 bg-muted-foreground/30 opacity-60 group-hover/dot:bg-muted-foreground/80 group-hover/dot:opacity-100 group-focus-visible/dot:bg-muted-foreground/80 group-focus-visible/dot:opacity-100",
                  )}
                />
              </button>
            </PreviewCard>
          );
        })}
      </div>
    </nav>
  );
}
