import { Loader2, LoaderCircle } from "lucide-react";
import { cn } from "@/lib/utils";

export type SpinnerProps = {
  className?: string;
  circle?: boolean;
  /** Accessible label turned into `role="img"`; omitted hides the spinner. */
  label?: string;
};

/**
 * Shared spinning indicator. The animation lives on the HTML wrapper span so
 * WebKit can composite it instead of repainting the SVG each frame.
 */
export function Spinner({ className, circle = false, label }: SpinnerProps) {
  const Icon = circle ? LoaderCircle : Loader2;
  return (
    <span
      aria-hidden={label ? undefined : "true"}
      aria-label={label}
      role="img"
      className={cn(
        "inline-flex shrink-0 animate-spin will-change-transform",
        className,
      )}
    >
      <Icon className="size-full" aria-hidden="true" />
    </span>
  );
}
