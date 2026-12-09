import { PreviewCard as BasePreviewCard } from "@base-ui/react/preview-card";
import { type ReactNode, useState } from "react";
import { cn } from "../../lib/utils";
import { useEscapeDismiss } from "./escape-layer";

export type PreviewCardProps = {
  /** Trigger element that reveals the floating preview when hovered or focused. */
  children: ReactNode;
  /** Floating card content rendered in a portal beside the trigger. */
  content: ReactNode;
  /** Suppresses the preview while another overlay or inline editor is active. */
  disabled?: boolean;
  /** Delay before opening on hover, in milliseconds. */
  delay?: number;
  /** Delay before closing after hover leaves, in milliseconds. */
  closeDelay?: number;
  side?: "top" | "right" | "bottom" | "left";
  align?: "start" | "center" | "end";
  sideOffset?: number;
  className?: string;
};

/**
 * Floating detail card built on Base UI PreviewCard. Used for read-only hover
 * previews beside sidebar rows without stealing pointer clicks or leaving stale
 * popups when Escape is pressed.
 */
export function PreviewCard({
  children,
  content,
  disabled = false,
  delay = 280,
  closeDelay = 80,
  side = "right",
  align = "start",
  sideOffset = 10,
  className,
}: PreviewCardProps) {
  const [open, setOpen] = useState(false);
  const visible = !disabled && open;

  useEscapeDismiss(visible, () => {
    setOpen(false);
  });

  return (
    <BasePreviewCard.Root
      open={visible}
      onOpenChange={(nextOpen) => {
        if (!disabled) {
          setOpen(nextOpen);
        }
      }}
    >
      <BasePreviewCard.Trigger
        delay={delay}
        closeDelay={closeDelay}
        render={<div className="block min-w-0" />}
      >
        {children}
      </BasePreviewCard.Trigger>
      <BasePreviewCard.Portal>
        <BasePreviewCard.Positioner
          side={side}
          align={align}
          sideOffset={sideOffset}
          className="pointer-events-none z-50"
        >
          <BasePreviewCard.Popup
            data-preview-card-popup
            className={cn(
              "w-60 rounded-card border border-border-strong/80 bg-surface-raised p-3 text-xs text-foreground shadow-2xl outline-none",
              className,
            )}
          >
            {content}
          </BasePreviewCard.Popup>
        </BasePreviewCard.Positioner>
      </BasePreviewCard.Portal>
    </BasePreviewCard.Root>
  );
}
