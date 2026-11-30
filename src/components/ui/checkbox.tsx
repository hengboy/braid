import { Checkbox as BaseCheckbox } from "@base-ui/react/checkbox";
import { Check } from "lucide-react";
import type { ComponentProps } from "react";
import { cn } from "../../lib/utils";

export type CheckboxProps = ComponentProps<typeof BaseCheckbox.Root>;

/**
 * Checkbox built on the Base UI primitive. Base UI renders the control as a
 * visually styled element backed by a hidden native input, so form semantics,
 * keyboard toggling and screen-reader state come from the primitive.
 */
export function Checkbox({ className, ...props }: CheckboxProps) {
  return (
    <BaseCheckbox.Root
      className={cn(
        "inline-flex size-4 shrink-0 items-center justify-center rounded-sm border border-border-strong bg-surface-raised",
        "hover:border-accent/70",
        "data-[checked]:border-accent data-[checked]:bg-accent data-[checked]:text-accent-foreground",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        "disabled:cursor-not-allowed disabled:opacity-45",
        className,
      )}
      {...props}
    >
      <BaseCheckbox.Indicator>
        <Check aria-hidden="true" className="size-3" strokeWidth={3} />
      </BaseCheckbox.Indicator>
    </BaseCheckbox.Root>
  );
}
