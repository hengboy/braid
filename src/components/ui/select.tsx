import { Select as BaseSelect } from "@base-ui/react/select";
import { Check, ChevronDown } from "lucide-react";
import {
  Children,
  isValidElement,
  type ReactElement,
  type ReactNode,
} from "react";
import { cn } from "../../lib/utils";

/** Change payload matching the `event.target.value` shape native select handlers read. */
export type SelectChangeEvent = { target: { value: string } };

export type SelectOption = { value: string; label: ReactNode };

/** Default framed trigger, or a borderless trigger for toolbar contexts. */
export type SelectVariant = "default" | "ghost";

export type SelectProps = {
  id?: string;
  value: string;
  onChange?: (event: SelectChangeEvent) => void;
  variant?: SelectVariant;
  className?: string;
  children?: ReactNode;
};

type SelectEntry =
  | ({ kind: "option" } & SelectOption)
  | { kind: "group"; label: ReactNode; options: SelectOption[] };

const SELECT_VARIANTS: Record<SelectVariant, string> = {
  default:
    "border border-border bg-surface-raised text-foreground hover:border-border-strong hover:bg-surface-muted",
  ghost:
    "border border-transparent bg-transparent text-muted-foreground hover:bg-surface-muted hover:text-foreground",
};

function elementWithProps<T>(
  child: ReactNode,
): { type: ReactElement["type"]; props: T } | null {
  if (!isValidElement(child)) {
    return null;
  }
  return { type: child.type, props: child.props as T };
}

function optionFrom(child: ReactNode): SelectOption | null {
  const element = elementWithProps<{
    value?: string;
    children?: ReactNode;
  }>(child);
  if (!element || element.type !== "option") {
    return null;
  }
  return {
    value: String(element.props.value ?? ""),
    label: element.props.children,
  };
}

function entriesFromChildren(children: ReactNode): SelectEntry[] {
  const entries: SelectEntry[] = [];
  Children.forEach(children, (child) => {
    const option = optionFrom(child);
    if (option) {
      entries.push({ kind: "option", ...option });
      return;
    }
    const group = elementWithProps<{
      label?: ReactNode;
      children?: ReactNode;
    }>(child);
    if (!group || group.type !== "optgroup") {
      return;
    }
    const options: SelectOption[] = [];
    Children.forEach(group.props.children, (groupChild) => {
      const grouped = optionFrom(groupChild);
      if (grouped) {
        options.push(grouped);
      }
    });
    entries.push({ kind: "group", label: group.props.label, options });
  });
  return entries;
}

/**
 * Select built on the Base UI select primitive. Base UI owns the trigger,
 * listbox roles, typeahead, arrow/Home/End navigation and escape handling, so
 * the wrapper only maps declarations back to the `value`/`onChange` contract
 * the composer uses and frames the popup with theme tokens. Native
 * `<optgroup>` children render as labelled groups in the list.
 */
export function Select({
  id,
  value,
  onChange,
  variant = "default",
  className,
  children,
}: SelectProps) {
  const entries = entriesFromChildren(children);
  const items = entries.flatMap((entry) =>
    entry.kind === "group" ? entry.options : [entry],
  );

  const renderOption = (option: SelectOption, key: string) => (
    <BaseSelect.Item
      key={key}
      value={option.value}
      className={cn(
        "grid cursor-default grid-cols-[1rem_1fr] items-center gap-1.5 rounded-sm py-1 pr-2 pl-1 text-xs text-foreground select-none",
        "data-[highlighted]:bg-surface-muted data-[highlighted]:text-foreground",
        "data-[selected]:font-medium",
      )}
    >
      <BaseSelect.ItemIndicator className="col-start-1">
        <Check
          aria-hidden="true"
          className="size-3 text-accent"
          strokeWidth={3}
        />
      </BaseSelect.ItemIndicator>
      <BaseSelect.ItemText className="col-start-2">
        {option.label}
      </BaseSelect.ItemText>
    </BaseSelect.Item>
  );

  return (
    <BaseSelect.Root
      items={items}
      value={value}
      onValueChange={(next) => {
        if (next === null) return;
        onChange?.({ target: { value: String(next) } });
      }}
    >
      <BaseSelect.Trigger
        id={id}
        className={cn(
          "inline-flex h-8 items-center justify-between gap-2 rounded-md pr-1 pl-2 text-xs transition-colors",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          "disabled:cursor-not-allowed disabled:opacity-45",
          SELECT_VARIANTS[variant],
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
          <BaseSelect.Popup className="min-w-[var(--anchor-width)] rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl">
            <BaseSelect.List>
              {entries.map((entry, entryIndex) =>
                entry.kind === "group" ? (
                  <BaseSelect.Group
                    key={`group-${entryIndex}`}
                    className="py-1 first:pt-0 last:pb-0"
                  >
                    <BaseSelect.GroupLabel className="px-2 pt-1 pb-1 text-[0.65rem] font-medium tracking-wide text-muted-foreground uppercase">
                      {entry.label}
                    </BaseSelect.GroupLabel>
                    {entry.options.map((option, optionIndex) =>
                      renderOption(option, `${entryIndex}-${optionIndex}`),
                    )}
                  </BaseSelect.Group>
                ) : (
                  renderOption(entry, `option-${entryIndex}`)
                ),
              )}
            </BaseSelect.List>
          </BaseSelect.Popup>
        </BaseSelect.Positioner>
      </BaseSelect.Portal>
    </BaseSelect.Root>
  );
}
