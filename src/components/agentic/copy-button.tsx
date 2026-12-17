import { Check, Copy } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";

export type CopyButtonProps = {
  /** Text written to the clipboard. */
  text: string;
  /** Accessible name and tooltip while the copy is idle. */
  label?: string;
  /** Keeps only the icon; the label stays in the accessible name and title. */
  iconOnly?: boolean;
  className?: string;
};

/**
 * One message-level copy affordance shared by the conversation bubbles and the
 * queue rows: it writes the text and confirms the copy for 1.5 seconds. A
 * missing or rejected clipboard write leaves the content untouched and the
 * control idle.
 */
export function CopyButton({
  text,
  label,
  iconOnly = false,
  className,
}: CopyButtonProps) {
  const t = useT();
  const resolvedLabel = label ?? t("Copy message");
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  const copy = () => {
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      return;
    }
    void clipboard.writeText(text).then(
      () => {
        setCopied(true);
        if (timerRef.current !== null) {
          window.clearTimeout(timerRef.current);
        }
        timerRef.current = window.setTimeout(() => setCopied(false), 1500);
      },
      () => {},
    );
  };

  return (
    <button
      type="button"
      aria-label={copied ? t("Copied") : resolvedLabel}
      title={copied ? t("Copied") : resolvedLabel}
      onClick={copy}
      className={cn(
        "inline-flex h-6 items-center rounded-md text-2xs text-muted-foreground transition-colors hover:bg-surface-muted/60 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus/70",
        iconOnly ? "w-6 justify-center px-0" : "gap-1 px-1.5",
        className,
      )}
    >
      {copied ? (
        <Check className="size-3 text-success" aria-hidden="true" />
      ) : (
        <Copy className="size-3" aria-hidden="true" />
      )}
      {iconOnly ? null : <span>{copied ? t("Copied") : t("Copy")}</span>}
    </button>
  );
}
