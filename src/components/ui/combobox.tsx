import { useState } from "react";
import { cn } from "../../lib/utils";
import { Input } from "./input";

export type ComboboxOption = {
  value: string;
  label: string;
};

export type ComboboxSelectionEvent = {
  metaKey: boolean;
  ctrlKey: boolean;
};

export type ComboboxProps = {
  /** Accessible name of the filter field. */
  searchLabel: string;
  /** Accessible name of the option list. */
  listLabel: string;
  options: ComboboxOption[];
  /** Values currently selected; the list marks each one with `aria-selected`. */
  selected: string[];
  onSelect: (value: string, event: ComboboxSelectionEvent) => void;
  emptyLabel?: string;
};

/**
 * Searchable single-list picker. The search field narrows the options by label,
 * and each option reports the modifier keys of its activation so a caller can
 * implement additive selection without a second control.
 */
export function Combobox({
  searchLabel,
  listLabel,
  options,
  selected,
  onSelect,
  emptyLabel = "No matches.",
}: ComboboxProps) {
  const [query, setQuery] = useState("");
  const needle = query.trim().toLocaleLowerCase();
  const visible = needle
    ? options.filter((option) =>
        option.label.toLocaleLowerCase().includes(needle),
      )
    : options;

  return (
    <div className="flex min-h-0 flex-col gap-1.5">
      <Input
        type="search"
        aria-label={searchLabel}
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        placeholder="Search"
        autoComplete="off"
      />
      <div
        role="listbox"
        aria-label={listLabel}
        aria-multiselectable="true"
        className="flex max-h-64 flex-col gap-0.5 overflow-y-auto"
      >
        {visible.length === 0 ? (
          <p className="px-2 py-1 text-xs text-muted-foreground">
            {emptyLabel}
          </p>
        ) : (
          visible.map((option) => {
            const active = selected.includes(option.value);
            return (
              <button
                key={option.value}
                type="button"
                role="option"
                aria-selected={active}
                onClick={(event) =>
                  onSelect(option.value, {
                    metaKey: event.metaKey,
                    ctrlKey: event.ctrlKey,
                  })
                }
                className={cn(
                  "w-full rounded-sm px-2 py-1.5 text-left text-xs transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  active
                    ? "bg-surface-muted font-medium text-foreground"
                    : "text-muted-foreground hover:bg-surface-muted/60 hover:text-foreground",
                )}
              >
                {option.label}
              </button>
            );
          })
        )}
      </div>
    </div>
  );
}
