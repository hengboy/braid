import { Dialog as BaseDialog } from "@base-ui/react/dialog";
import type { ReactNode } from "react";
import { cn } from "../../lib/utils";

export type DialogProps = {
  open: boolean;
  onOpenChange?: (open: boolean) => void;
  title: string;
  description?: string;
  className?: string;
  children: ReactNode;
};

/**
 * Modal dialog built on the Base UI dialog. The primitive owns focus trapping,
 * escape handling, backdrop interaction and the `dialog` role, so the wrapper
 * only frames the popup with theme tokens.
 */
export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  className,
  children,
}: DialogProps) {
  return (
    <BaseDialog.Root open={open} onOpenChange={onOpenChange}>
      <BaseDialog.Portal>
        <BaseDialog.Backdrop className="fixed inset-0 z-40 bg-foreground/20" />
        <BaseDialog.Popup
          className={cn(
            "fixed top-1/2 left-1/2 z-50 w-80 -translate-x-1/2 -translate-y-1/2",
            "rounded-card border border-border bg-surface p-4 shadow-lg",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
            className,
          )}
        >
          <BaseDialog.Title className="text-sm font-semibold text-foreground">
            {title}
          </BaseDialog.Title>
          {description ? (
            <BaseDialog.Description className="mt-1 text-xs text-muted-foreground">
              {description}
            </BaseDialog.Description>
          ) : null}
          <div className="mt-3">{children}</div>
        </BaseDialog.Popup>
      </BaseDialog.Portal>
    </BaseDialog.Root>
  );
}
