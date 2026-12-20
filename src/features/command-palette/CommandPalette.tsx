import {
  type KeyboardEvent,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { PaletteItem } from "./paletteItems";

export type CommandPaletteProps = {
  open: boolean;
  items: PaletteItem[];
  onOpenChange: (open: boolean) => void;
};

type PaletteGroup = {
  name: string;
  items: PaletteItem[];
};

function optionElementId(item: PaletteItem): string {
  return `command-palette-option-${item.id}`;
}

/** Whether one item matches the lower-cased query over its label or keywords. */
function matchesQuery(item: PaletteItem, query: string): boolean {
  if (query.length === 0) {
    return true;
  }
  if (item.label.toLowerCase().includes(query)) {
    return true;
  }
  return (item.keywords ?? []).some((keyword) =>
    keyword.toLowerCase().includes(query),
  );
}

/**
 * Groups items in first-appearance order. A group with no surviving item is
 * dropped so its heading never claims an empty section.
 */
function groupItems(items: PaletteItem[], query: string): PaletteGroup[] {
  const groups: PaletteGroup[] = [];
  const byName = new Map<string, PaletteGroup>();
  for (const item of items) {
    if (!matchesQuery(item, query)) {
      continue;
    }
    let group = byName.get(item.group);
    if (!group) {
      group = { name: item.group, items: [] };
      byName.set(item.group, group);
      groups.push(group);
    }
    group.items.push(item);
  }
  return groups;
}

/**
 * Bounded time window that may reclaim the search field from the dialog
 * primitive. The portal mounts the field a commit after the palette opens and
 * the primitive then runs its own focus pass, which may land on the popup or
 * back on the opener, so a single attempt is not enough.
 */
const FOCUS_RETRY_INTERVAL_MS = 30;
const FOCUS_RETRY_WINDOW_MS = 400;

/**
 * Command palette dialog. The workbench owns whether it is open; this surface
 * owns the query, the keyboard highlight and focus restoration so a selection
 * returns focus to wherever the operator was before invoking it.
 */
export function CommandPalette({
  open,
  items,
  onOpenChange,
}: CommandPaletteProps) {
  const t = useT();
  const [query, setQuery] = useState("");
  const [highlighted, setHighlighted] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const previouslyFocused = useRef<HTMLElement | null>(null);
  const wasOpen = useRef(false);
  // Mirrors `open` for the deferred ref callback and pending timers, which must
  // read the committed value rather than a captured render.
  const openRef = useRef(open);
  openRef.current = open;
  const lastRenderedOpen = useRef(false);
  if (open && !lastRenderedOpen.current) {
    const active = document.activeElement;
    if (active instanceof HTMLElement && !active.closest('[role="dialog"]')) {
      previouslyFocused.current = active;
    }
  }
  lastRenderedOpen.current = open;
  const focusTimer = useRef<number | null>(null);
  const restoreTimer = useRef<number | null>(null);

  const cancelFocusRetry = () => {
    if (focusTimer.current !== null) {
      window.clearTimeout(focusTimer.current);
      focusTimer.current = null;
    }
  };

  // Re-focus the field until the dialog primitive's own focus pass is over.
  // Keeps running for the whole window even after the first success, because
  // that pass can steal focus again tens of milliseconds later.
  const startFocusRetry = () => {
    cancelFocusRetry();
    if (!openRef.current) {
      return;
    }
    const deadline = Date.now() + FOCUS_RETRY_WINDOW_MS;
    const reclaim = () => {
      focusTimer.current = null;
      const input = inputRef.current;
      if (!openRef.current || input === null) {
        return;
      }
      const dialog = input.closest('[role="dialog"]');
      const focused = document.activeElement;
      const insideDialog =
        dialog !== null && focused !== null && dialog.contains(focused);
      if (!insideDialog) {
        input.focus();
      }
      if (openRef.current && Date.now() < deadline) {
        focusTimer.current = window.setTimeout(
          reclaim,
          FOCUS_RETRY_INTERVAL_MS,
        );
      }
    };
    reclaim();
  };

  // The portalled field attaches after the first layout pass, so it opens the
  // retry window the instant it mounts while the palette is open.
  const attachInput = (element: HTMLInputElement | null) => {
    inputRef.current = element;
    if (element !== null && openRef.current) {
      startFocusRetry();
    }
  };

  // Opening captures the current focus and clears the previous query; closing
  // returns focus to the captured element. A layout effect keeps the restore in
  // the same commit that unmounts the dialog.
  useLayoutEffect(() => {
    if (open) {
      if (restoreTimer.current !== null) {
        window.clearTimeout(restoreTimer.current);
        restoreTimer.current = null;
      }
      if (!wasOpen.current) {
        if (
          previouslyFocused.current === null ||
          !previouslyFocused.current.isConnected
        ) {
          const active = document.activeElement;
          previouslyFocused.current =
            active instanceof HTMLElement && !active.closest('[role="dialog"]')
              ? active
              : null;
        }
        setQuery("");
        setHighlighted(0);
        startFocusRetry();
      } else {
        inputRef.current?.focus();
      }
    } else if (wasOpen.current) {
      cancelFocusRetry();
      const target = previouslyFocused.current;
      previouslyFocused.current = null;
      if (target?.isConnected) {
        target.focus();
        // The dialog primitive may restore its own focus target during its
        // unmount cleanup; re-assert the opener on the next task.
        restoreTimer.current = window.setTimeout(() => {
          restoreTimer.current = null;
          if (!openRef.current && target.isConnected) {
            target.focus();
          }
        }, 0);
      }
    }
    wasOpen.current = open;
  });

  // A pending retry must never outlive the palette itself. When the workbench
  // conditionally unmounts the palette on close, restore focus from cleanup.
  useEffect(
    () => () => {
      cancelFocusRetry();
      if (restoreTimer.current !== null) {
        window.clearTimeout(restoreTimer.current);
        restoreTimer.current = null;
      }
      const target = previouslyFocused.current;
      previouslyFocused.current = null;
      if (target?.isConnected) {
        target.focus();
        window.setTimeout(() => {
          if (target.isConnected) {
            target.focus();
          }
        }, 0);
      }
    },
    [],
  );

  const normalizedQuery = query.trim().toLowerCase();
  const groups = useMemo(
    () => groupItems(items, normalizedQuery),
    [items, normalizedQuery],
  );
  const flatItems = useMemo(
    () => groups.flatMap((group) => group.items),
    [groups],
  );
  const activeIndex =
    flatItems.length === 0 ? -1 : Math.min(highlighted, flatItems.length - 1);
  const activeItem = activeIndex >= 0 ? flatItems[activeIndex] : undefined;

  const moveHighlight = (delta: number) => {
    if (flatItems.length === 0) {
      return;
    }
    setHighlighted(
      (current) =>
        (Math.min(current, flatItems.length - 1) + delta + flatItems.length) %
        flatItems.length,
    );
  };

  // Closing precedes execution so a handler that opens another surface never
  // stacks the palette underneath it.
  const runItem = (item: PaletteItem) => {
    onOpenChange(false);
    void item.run();
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveHighlight(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      moveHighlight(-1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      if (activeItem) {
        runItem(activeItem);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      onOpenChange(false);
    }
  };

  let optionIndex = -1;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => onOpenChange(next)}
      title={t("Command palette")}
      className="top-[12%] w-[min(34rem,92vw)] translate-y-0"
    >
      <div className="flex flex-col gap-2">
        <Input
          ref={attachInput}
          role="combobox"
          aria-label={t("Search commands")}
          aria-autocomplete="list"
          aria-expanded={open}
          aria-controls="command-palette-list"
          aria-activedescendant={
            activeItem ? optionElementId(activeItem) : undefined
          }
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setHighlighted(0);
          }}
          onKeyDown={onInputKeyDown}
        />
        <div
          id="command-palette-list"
          role="listbox"
          aria-label={t("Commands")}
          className="max-h-[60vh] overflow-y-auto"
        >
          {groups.map((group) => (
            <fieldset
              key={group.name}
              aria-label={group.name}
              className="m-0 border-0 p-0"
            >
              <div className="px-2 pt-2 pb-1 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
                {group.name}
              </div>
              {group.items.map((item) => {
                optionIndex += 1;
                const selected = optionIndex === activeIndex;
                return (
                  <button
                    key={item.id}
                    id={optionElementId(item)}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    tabIndex={-1}
                    data-highlighted={selected ? "true" : undefined}
                    className={cn(
                      "block w-full cursor-pointer rounded-md px-2 py-1.5 text-left text-sm text-foreground",
                      selected ? "bg-surface-muted" : "hover:bg-surface-muted",
                    )}
                    onMouseMove={() => setHighlighted(optionIndex)}
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => runItem(item)}
                  >
                    {item.label}
                  </button>
                );
              })}
            </fieldset>
          ))}
          {flatItems.length === 0 ? (
            <p className="px-2 py-3 text-sm text-muted-foreground">
              {t("No results")}
            </p>
          ) : null}
        </div>
      </div>
    </Dialog>
  );
}
