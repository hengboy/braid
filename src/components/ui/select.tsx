import { Select as BaseSelect } from "@base-ui/react/select";
import { Check, ChevronDown } from "lucide-react";
import { Children, isValidElement, type ReactNode } from "react";
import { cn } from "../../lib/utils";

/** Change payload matching the `event.target.value` shape native select handlers read. */
export type SelectChangeEvent = { target: { value: string } };

export type SelectOption = { value: string; label: ReactNode };

export type SelectProps = {
  id?: string;
  value: string;
  onChange?: (event: SelectChangeEvent) => void;
  className?: string;
  children?: ReactNode;
};

function optionsFromChildren(children: ReactNode): SelectOption[] {
  const options: SelectOption[] = [];
  Children.forEach(children, (child) => {
    if (!isValidElement<{ value?: string; children?: ReactNode }>(child)) {
      return;
    }
    if (child.type !== "option") {
      return;
    }
    options.push({
      value: String(child.props.value ?? ""),
      label: child.props.children,
    });
  });
  return options;
}

/**
 * Select built on the Base UI select primitive. Base UI owns the trigger,
 * listbox roles, typeahead, arrow/Home/End navigation and escape handling, so
 * the wrapper only maps declarations back to the `value`/`onChange` contract
 * the composer uses and frames the popup with theme tokens.
 */
export function Select({
  id,
  value,
  onChange,
  className,
  children,
}: SelectProps) {
  const options = optionsFromChildren(children);

  return (
    <BaseSelect.Root
      items={options}
      value={value}
      onValueChange={(next) => {
        if (next === null) return;
        onChange?.({ target: { value: String(next) } });
      }}
    >
      <BaseSelect.Trigger
        id={id}
        className={cn(
          "inline-flex h-8 items-center justify-between gap-2 rounded-md border border-border bg-surface pr-1 pl-2 text-xs text-foreground",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
          "disabled:cursor-not-allowed disabled:opacity-50",
          className,
        )}
      >
        <BaseSelect.Value />
        <BaseSelect.Icon className="flex items-center">
          <ChevronDown
            aria-hidden="true"
            className="size-3.5 text-muted-foreground"
          />
        </BaseSelect.Icon>
      </BaseSelect.Trigger>
      <BaseSelect.Portal>
        <BaseSelect.Positioner className="z-50 outline-none" sideOffset={4}>
          <BaseSelect.Popup className="min-w-[var(--anchor-width)] rounded-md border border-border bg-surface-raised p-1 shadow-lg">
            <BaseSelect.List>
              {options.map((option) => (
                <BaseSelect.Item
                  key={option.value}
                  value={option.value}
                  className={cn(
                    "grid cursor-default grid-cols-[1rem_1fr] items-center gap-1.5 rounded-sm py-1 pr-2 pl-1 text-xs text-foreground select-none",
                    "data-[highlighted]:bg-accent data-[highlighted]:text-accent-foreground",
                  )}
                >
                  <BaseSelect.ItemIndicator className="col-start-1">
                    <Check
                      aria-hidden="true"
                      className="size-3"
                      strokeWidth={3}
                    />
                  </BaseSelect.ItemIndicator>
                  <BaseSelect.ItemText className="col-start-2">
                    {option.label}
                  </BaseSelect.ItemText>
                </BaseSelect.Item>
              ))}
            </BaseSelect.List>
          </BaseSelect.Popup>
        </BaseSelect.Positioner>
      </BaseSelect.Portal>
    </BaseSelect.Root>
  );
}
