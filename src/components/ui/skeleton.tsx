import type { HTMLAttributes } from "react";
import { cn } from "@/lib/utils";

/** Placeholder block that pulses on the compositor without moving layout. */
export function Skeleton({
  className,
  ...props
}: HTMLAttributes<HTMLSpanElement>) {
  return (
    <span
      aria-hidden="true"
      {...props}
      className={cn("braid-skeleton block", className)}
    />
  );
}
