import type { Turn } from "@braid/protocol-ts";
import { useMemo } from "react";
import { PreviewCard } from "@/components/ui/preview-card";
import { cn } from "@/lib/utils";

export type UserInputHistoryRailProps = {
  /** Committed turns of the selected thread, in conversation order. */
  turns: Turn[];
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
 * committed prompt sits beside the sidebar; the first dot keeps full contrast
 * while the rest stay muted until hovered or focused. Hovering a dot previews
 * the prompt, and selecting it scrolls the virtualized timeline to that turn.
 */
export function UserInputHistoryRail({
  turns,
  onSelect,
}: UserInputHistoryRailProps) {
  const messages = useMemo(
    () =>
      turns.filter(
        (turn) => turn.status !== "queued" && turn.rolled_back_at == null,
      ),
    [turns],
  );

  if (messages.length === 0) {
    return null;
  }

  return (
    <nav
      aria-label="User message history"
      data-testid="user-input-history-rail"
      className="flex w-8 shrink-0 flex-col overflow-y-auto border-r border-border/50 py-3"
    >
      <div className="m-auto flex flex-col items-center gap-1">
        {messages.map((turn, index) => {
          const text = turn.user_message.text.trim();
          const attachments = turn.user_message.attachments.length;
          const time = formatMessageTime(turn.created_at);
          const first = index === 0;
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
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] font-semibold text-muted-foreground">
                      User message {index + 1}
                    </span>
                    {time ? (
                      <span className="shrink-0 text-[11px] text-muted-foreground">
                        {time}
                      </span>
                    ) : null}
                  </div>
                  <p className="max-h-48 overflow-hidden whitespace-pre-wrap break-words text-xs leading-relaxed text-foreground">
                    {text || "Attachment-only message"}
                  </p>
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
                aria-label={`Jump to message ${index + 1}`}
                data-user-turn-id={turn.turn_id}
                data-muted={first ? undefined : "true"}
                onClick={() => onSelect(turn.turn_id)}
                className="group/dot flex size-4 items-center justify-center rounded-full focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                <span
                  aria-hidden="true"
                  className={cn(
                    "size-2 rounded-full transition-[background-color,opacity]",
                    first
                      ? "bg-foreground"
                      : "bg-muted-foreground/40 opacity-50 group-hover/dot:bg-foreground group-hover/dot:opacity-100 group-focus-visible/dot:bg-foreground group-focus-visible/dot:opacity-100",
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
