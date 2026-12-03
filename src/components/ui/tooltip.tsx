import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

export type TooltipProps = {
  /** Full text the truncated row content stands for. */
  label: string;
  children: ReactNode;
  className?: string;
};

/**
 * Minimal hover and keyboard tooltip for truncated row content. The title
 * attribute keeps the full text addressable without adding a portal or
 * another focus target to a dense timeline row.
 */
export function Tooltip({ label, children, className }: TooltipProps) {
  return (
    <span
      className={cn("block min-w-0", className)}
      title={label.trim() ? label : undefined}
    >
      {children}
    </span>
  );
}
