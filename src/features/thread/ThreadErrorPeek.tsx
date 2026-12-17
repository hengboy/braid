import { type RefObject, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { type Translate, useT } from "@/lib/i18n";

/** Reduced failure record of one thread's latest failed turn. */
export type ThreadErrorHint = {
  reason: string;
  code: string | null;
  ordinal: number;
  finishedAt: number | null;
};

export type ThreadErrorPeekProps = {
  open: boolean;
  threadTitle: string;
  hint: ThreadErrorHint;
  /** Trigger element ignored by the outside-press dismissal so it can toggle. */
  triggerRef?: RefObject<HTMLElement | null>;
  onEnter: () => void;
  onClose: () => void;
};

function finishedAtLabel(value: number | null, t: Translate): string {
  if (value === null || !Number.isFinite(value) || value <= 0) {
    return t("Unknown");
  }
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? String(value) : date.toISOString();
}

/**
 * Lightweight popover anchored to an error-state sidebar row: the thread
 * title, the one-line failure reason, code/ordinal/time metadata, and actions
 * to enter the conversation or copy the reason. Escape goes through the shared
 * topmost-only layer and any outside pointer press dismisses it.
 */
export function ThreadErrorPeek({
  open,
  threadTitle,
  hint,
  triggerRef,
  onEnter,
  onClose,
}: ThreadErrorPeekProps) {
  const t = useT();
  const panelRef = useRef<HTMLDivElement>(null);
  const [copyError, setCopyError] = useState<string | null>(null);

  useEscapeDismiss(open, onClose);

  useEffect(() => {
    if (open) {
      setCopyError(null);
    }
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) {
        return;
      }
      if (panelRef.current?.contains(target)) {
        return;
      }
      if (triggerRef?.current?.contains(target)) {
        return;
      }
      onClose();
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [open, onClose, triggerRef]);

  if (!open) {
    return null;
  }

  const copyReason = async () => {
    try {
      await navigator.clipboard.writeText(hint.reason);
      setCopyError(null);
    } catch {
      setCopyError(t("Could not copy to clipboard."));
    }
  };

  return (
    <div
      ref={panelRef}
      role="dialog"
      aria-label={t("Failure reason")}
      data-testid="thread-error-peek"
      className="absolute top-full left-2 z-50 mt-1 w-64 rounded-card border border-border-strong bg-surface-raised p-3 text-xs text-foreground shadow-2xl"
    >
      <p className="break-words text-[13px] font-medium leading-snug">
        {threadTitle}
      </p>
      <p
        data-testid="thread-error-peek-reason"
        className="mt-1.5 break-words text-danger"
      >
        {hint.reason}
      </p>
      <p
        data-testid="thread-error-peek-meta"
        className="mt-1 text-[11px] text-muted-foreground"
      >
        {[
          hint.code?.trim() || t("(None)"),
          t("Turn {ordinal}", { ordinal: hint.ordinal }),
          finishedAtLabel(hint.finishedAt, t),
        ].join(" · ")}
      </p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <Button size="sm" variant="outline" onClick={onEnter}>
          {t("Open thread")}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => void copyReason()}>
          {t("Copy reason")}
        </Button>
      </div>
      {copyError ? (
        <p role="alert" className="mt-1 text-danger">
          {copyError}
        </p>
      ) : null}
    </div>
  );
}
