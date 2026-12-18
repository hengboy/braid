import { Check, Download } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { suggestMarkdownFilename } from "@/lib/save-markdown";
import { cn } from "@/lib/utils";
import { getPlatform } from "@/platform";

export type SaveMarkdownButtonProps = {
  /** The reply Markdown exactly as rendered in the bubble. */
  content: string;
  /** The turn's user prompt, used only to derive the suggested file name. */
  promptText: string | null;
};

const LABEL = "Save as Markdown file";
/** How long the saved check stays before the control returns to idle. */
const SAVED_FEEDBACK_MS = 1500;
/** How long a failed save keeps its reason on screen. */
const ERROR_FEEDBACK_MS = 5000;
const FALLBACK_ERROR = "the file could not be written";
// The source strings above are translated when rendered.
/** Same 24px icon control as the copy button, so the footer stays one row. */
const BUTTON_CLASS =
  "inline-flex h-6 w-6 items-center justify-center rounded-md text-2xs text-muted-foreground transition-colors hover:bg-surface-muted/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70";

/**
 * Saves one assistant reply through the host's save panel. The suggested name
 * is derived at click time from the turn's prompt; a cancelled panel and a
 * write failure both return the control to idle, while a failure keeps a
 * short-lived reason beside it.
 */
export function SaveMarkdownButton({
  content,
  promptText,
}: SaveMarkdownButtonProps) {
  const t = useT();
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const savedTimerRef = useRef<number | null>(null);
  const errorTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (savedTimerRef.current !== null) {
        window.clearTimeout(savedTimerRef.current);
      }
      if (errorTimerRef.current !== null) {
        window.clearTimeout(errorTimerRef.current);
      }
    };
  }, []);

  const clearSavedTimer = () => {
    if (savedTimerRef.current !== null) {
      window.clearTimeout(savedTimerRef.current);
      savedTimerRef.current = null;
    }
  };

  const clearError = () => {
    if (errorTimerRef.current !== null) {
      window.clearTimeout(errorTimerRef.current);
      errorTimerRef.current = null;
    }
    setError(null);
  };

  const save = async () => {
    if (saving) {
      return;
    }
    clearError();
    clearSavedTimer();
    setSaved(false);
    setSaving(true);
    try {
      const path = await (await getPlatform()).saveTextFile({
        suggestedName: suggestMarkdownFilename(promptText, content),
        content,
      });
      setSaving(false);
      if (path === null) {
        return;
      }
      setSaved(true);
      savedTimerRef.current = window.setTimeout(() => {
        savedTimerRef.current = null;
        setSaved(false);
      }, SAVED_FEEDBACK_MS);
    } catch (failure) {
      setSaving(false);
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : t(FALLBACK_ERROR),
      );
      errorTimerRef.current = window.setTimeout(() => {
        errorTimerRef.current = null;
        setError(null);
      }, ERROR_FEEDBACK_MS);
    }
  };

  return (
    <>
      <button
        type="button"
        aria-label={t(LABEL)}
        title={t(LABEL)}
        disabled={saving}
        onClick={() => void save()}
        className={cn(BUTTON_CLASS, saving && "opacity-60")}
      >
        {saving ? (
          <Spinner className="size-3" />
        ) : saved ? (
          <Check className="size-3 text-success" aria-hidden="true" />
        ) : (
          <Download className="size-3" aria-hidden="true" />
        )}
      </button>
      {error ? (
        <span
          role="status"
          data-save-markdown-error
          className="text-2xs text-danger"
        >
          {t("Save failed: {error}", { error })}
        </span>
      ) : null}
    </>
  );
}
