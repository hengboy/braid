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
        "h-9 w-full rounded-md border border-border bg-surface-raised px-2 text-sm text-foreground transition-colors",
        "placeholder:text-muted-foreground/70",
        "hover:border-border-strong",
        "focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        "aria-invalid:border-danger aria-invalid:focus-visible:outline-danger",
        "disabled:cursor-not-allowed disabled:opacity-45",
        className,
      )}
      {...props}
    />
  );
}
