import type { SelectHTMLAttributes } from "react";
import { cn } from "../../lib/utils";

export type SelectProps = SelectHTMLAttributes<HTMLSelectElement>;

/**
 * Native select primitive. A native control keeps keyboard behavior and
 * accessible names identical in the desktop and browser hosts.
 */
export function Select({ className, ...props }: SelectProps) {
  return (
    <select
      className={cn(
        "h-8 rounded-md border border-zinc-200 bg-white px-2 text-xs text-zinc-900",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-600",
        "disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
      {...props}
    />
  );
}
