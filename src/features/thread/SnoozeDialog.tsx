import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";

const DAY_MS = 86_400_000;
const TEN_YEARS_MS = 10 * 365 * DAY_MS;

/** The presets the snooze dialog offers before a custom wake time. */
export type SnoozePreset = "tomorrow" | "next_week";

export type SnoozeDialogProps = {
  open: boolean;
  /** Threads the chosen wake time applies to. */
  threadIds: string[];
  onClose: () => void;
  /** Issues the snooze command for every named thread. */
  onSnooze: (threadIds: string[], snoozedUntil: number) => void;
};

function presetTime(preset: SnoozePreset, nowMs: number): number {
  return preset === "tomorrow" ? nowMs + DAY_MS : nowMs + 7 * DAY_MS;
}

/** Conversion from a `datetime-local` value to an absolute wake time. */
function parseCustomWake(value: string): number | null {
  if (value.length === 0) {
    return null;
  }
  const parsed = new Date(value).getTime();
  return Number.isFinite(parsed) ? parsed : null;
}

/**
 * Wake-time picker for one thread or a multi-selection. A wake time must be in
 * the future and no more than ten years ahead; the host re-checks the same
 * bounds, so a request that goes stale before it arrives is still rejected
 * through the command banner.
 */
export function SnoozeDialog({
  open,
  threadIds,
  onClose,
  onSnooze,
}: SnoozeDialogProps) {
  const [preset, setPreset] = useState<SnoozePreset>("tomorrow");
  const [custom, setCustom] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setPreset("tomorrow");
      setCustom("");
      setError(null);
    }
  }, [open]);

  const submit = () => {
    const nowMs = Date.now();
    const customWake = parseCustomWake(custom);
    const wake = customWake ?? presetTime(preset, nowMs);
    if (wake <= nowMs || wake > nowMs + TEN_YEARS_MS) {
      setError("Snooze time must be in the future and within ten years.");
      return;
    }
    setError(null);
    onSnooze(threadIds, wake);
    onClose();
  };

  if (!open) {
    return null;
  }

  const title = threadIds.length > 1 ? "Snooze threads" : "Snooze thread";

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center">
      <div
        aria-hidden="true"
        className="absolute inset-0 bg-black/70 backdrop-blur-sm"
        onClick={onClose}
      />
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            onClose();
          }
        }}
        className="relative z-50 w-80 rounded-card border border-border-strong bg-surface-raised p-4 text-foreground shadow-2xl"
      >
        <h2 className="text-sm font-semibold text-foreground">{title}</h2>
        <p className="mt-1 text-xs text-muted-foreground">
          Choose when the thread should return to the inbox.
        </p>
        <div className="mt-3 flex flex-col gap-2">
          <div className="flex gap-1.5">
            <Button
              size="sm"
              variant={preset === "tomorrow" && !custom ? "default" : "outline"}
              onClick={() => {
                setCustom("");
                setPreset("tomorrow");
                setError(null);
              }}
            >
              Tomorrow
            </Button>
            <Button
              size="sm"
              variant={
                preset === "next_week" && !custom ? "default" : "outline"
              }
              onClick={() => {
                setCustom("");
                setPreset("next_week");
                setError(null);
              }}
            >
              Next week
            </Button>
          </div>
          <label className="flex flex-col gap-1 text-xs text-muted-foreground">
            Custom wake time
            <input
              type="datetime-local"
              aria-label="Custom wake time"
              value={custom}
              onChange={(event) => {
                setCustom(event.target.value);
                setError(null);
              }}
              className="rounded-sm border border-border bg-surface-raised px-2 py-1 text-sm text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            />
          </label>
          {error ? (
            <p role="alert" className="text-xs text-danger">
              {error}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button variant="outline" size="sm" onClick={onClose}>
              Cancel
            </Button>
            <Button size="sm" onClick={submit}>
              Snooze
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
