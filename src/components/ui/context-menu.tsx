import { type ReactNode, useEffect } from "react";
import { createPortal } from "react-dom";
import { cn } from "../../lib/utils";

export type ContextMenuProps = {
  open: boolean;
  /** Viewport coordinates of the pointer that opened the menu. */
  x: number;
  y: number;
  /** Accessible name of the popup, also reported by `role="menu"`. */
  label: string;
  onClose: () => void;
  children: ReactNode;
};

/**
 * Pointer-positioned menu for right-click actions. It renders in a portal so a
 * scrolling sidebar cannot clip it, closes on Escape or an outside press, and
 * keeps its rows in the normal tab order for keyboard use.
 */
export function ContextMenu({
  open,
  x,
  y,
  label,
  onClose,
  children,
}: ContextMenuProps) {
  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (
        target instanceof Element &&
        target.closest("[data-context-menu-popup]")
      ) {
        return;
      }
      onClose();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  return createPortal(
    <div
      data-context-menu-popup
      role="menu"
      aria-label={label}
      style={{ left: x, top: y }}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          onClose();
        }
      }}
      className={cn(
        "fixed z-50 min-w-44 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl",
      )}
    >
      {children}
    </div>,
    document.body,
  );
}

export type ContextMenuItemProps = {
  children: ReactNode;
  onClick: () => void;
  disabled?: boolean;
};

/** One actionable context-menu row. */
export function ContextMenuItem({
  children,
  onClick,
  disabled = false,
}: ContextMenuItemProps) {
  return (
    <button
      type="button"
      role="menuitem"
      disabled={disabled}
      onClick={onClick}
      className={cn(
        "flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground outline-none select-none",
        "hover:bg-surface-muted hover:text-foreground focus-visible:bg-surface-muted focus-visible:text-foreground focus-visible:outline-none",
        "disabled:pointer-events-none disabled:opacity-45",
      )}
    >
      {children}
    </button>
  );
}
