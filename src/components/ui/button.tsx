import { Button as BaseButton } from "@base-ui/react/button";
import type { ComponentProps } from "react";
import { cn } from "../../lib/utils";

export type ButtonVariant =
  | "default"
  | "secondary"
  | "outline"
  | "ghost"
  | "danger";
export type ButtonSize = "sm" | "md";

const VARIANTS: Record<ButtonVariant, string> = {
  default:
    "bg-accent text-accent-foreground hover:bg-accent/90 active:bg-accent/80",
  secondary:
    "border border-border bg-surface-raised text-foreground hover:border-border-strong hover:bg-surface-muted",
  outline:
    "border border-border bg-transparent text-foreground hover:border-border-strong hover:bg-surface-muted",
  ghost:
    "bg-transparent text-muted-foreground hover:bg-surface-muted hover:text-foreground",
  danger:
    "bg-danger text-accent-foreground hover:bg-danger/90 active:bg-danger/80",
};

const SIZES: Record<ButtonSize, string> = {
  sm: "h-7 gap-1 px-2 text-xs",
  md: "h-9 gap-1.5 px-3 text-sm",
};

export type ButtonProps = ComponentProps<typeof BaseButton> & {
  variant?: ButtonVariant;
  size?: ButtonSize;
};

/**
 * Accessible button primitive built on the Base UI button. Base UI keeps the
 * native `<button>` element, focus behavior and disabled semantics, so this
 * module only owns the token-driven styling.
 */
export function Button({
  variant = "default",
  size = "md",
  className,
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <BaseButton
      type={type}
      className={cn(
        "inline-flex items-center justify-center rounded-md font-medium transition-colors",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        "cursor-pointer disabled:cursor-not-allowed disabled:opacity-45",
        VARIANTS[variant],
        SIZES[size],
        className,
      )}
      {...props}
    />
  );
}
