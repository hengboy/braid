import { Input as BaseInput } from "@base-ui/react/input";
import type { ComponentProps } from "react";
import { cn } from "../../lib/utils";

export type InputProps = ComponentProps<typeof BaseInput>;

/**
 * Text input built on the Base UI input. The native element is preserved, so
 * browser autofill, validation and IME behavior stay intact.
 */
export function Input({ className, ...props }: InputProps) {
  return (
    <BaseInput
      className={cn(
        "h-9 w-full rounded-md border border-border bg-surface px-2 text-sm text-foreground",
        "placeholder:text-muted-foreground",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
        "disabled:cursor-not-allowed disabled:opacity-50",
        className,
      )}
      {...props}
    />
  );
}
