import { Menu as BaseMenu } from "@base-ui/react/menu";
import { ChevronRight } from "lucide-react";
import { type ReactNode, useState } from "react";
import { cn } from "../../lib/utils";

const POPUP_CLASS =
  "min-w-44 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl";

const ITEM_CLASS =
  "flex w-full cursor-default items-center justify-between gap-3 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground outline-none select-none data-[highlighted]:bg-surface-muted data-[highlighted]:text-foreground";

export type MenuProps = {
  /** Content of the trigger element; the wrapper owns the button itself. */
  trigger: ReactNode;
  /** Accessible name of the trigger button. */
  triggerLabel: string;
  className?: string;
  children: ReactNode;
  align?: "start" | "center" | "end";
  onOpenChange?: (open: boolean) => void;
};

/**
 * Action menu built on the Base UI menu. The primitive owns roving focus, type
 * ahead, submenu traversal and Escape dismissal; the wrapper only frames the
 * trigger and popup with the workbench theme tokens.
 */
export function Menu({
  trigger,
  triggerLabel,
  className,
  children,
  align = "end",
  onOpenChange,
}: MenuProps) {
  const [open, setOpen] = useState(false);
  const handleOpenChange = (nextOpen: boolean) => {
    setOpen(nextOpen);
    onOpenChange?.(nextOpen);
  };
  return (
    <BaseMenu.Root open={open} onOpenChange={handleOpenChange}>
      <BaseMenu.Trigger
        aria-label={triggerLabel}
        title={triggerLabel}
        // Replacing the primitive's press handlers keeps opening synchronous
        // and prevents Base UI's deferred trigger-press from reopening a menu
        // right after an item press closes it.
        onMouseDown={(event) => {
          event.preventBaseUIHandler();
          event.preventDefault();
        }}
        onClick={(event) => {
          event.preventBaseUIHandler();
          handleOpenChange(!open);
        }}
        className={cn(
          "inline-flex size-5 cursor-pointer items-center justify-center rounded-sm text-muted-foreground transition-colors",
          "hover:bg-surface-raised hover:text-foreground disabled:cursor-not-allowed",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          className,
        )}
      >
        {trigger}
      </BaseMenu.Trigger>
      <BaseMenu.Portal>
        <BaseMenu.Positioner sideOffset={6} align={align} className="z-50">
          <BaseMenu.Popup className={POPUP_CLASS}>{children}</BaseMenu.Popup>
        </BaseMenu.Positioner>
      </BaseMenu.Portal>
    </BaseMenu.Root>
  );
}

export type MenuItemProps = {
  children: ReactNode;
  /** Optional leading icon, hidden from assistive technology. */
  icon?: ReactNode;
  onClick?: () => void;
};

function MenuIcon({ icon }: { icon: ReactNode }) {
  return (
    <span aria-hidden="true" className="shrink-0">
      {icon}
    </span>
  );
}

/** One actionable menu row. */
export function MenuItem({ children, icon, onClick }: MenuItemProps) {
  return (
    <BaseMenu.Item className={ITEM_CLASS} onClick={onClick}>
      <span className="flex min-w-0 items-center gap-2">
        {icon ? <MenuIcon icon={icon} /> : null}
        <span className="truncate">{children}</span>
      </span>
    </BaseMenu.Item>
  );
}

export type MenuSubmenuProps = {
  label: string;
  /** Optional leading icon, hidden from assistive technology. */
  icon?: ReactNode;
  children: ReactNode;
};

/**
 * A nested menu whose flyout opens as soon as the pointer enters its trigger
 * and stays reachable by click, Enter, Space or ArrowRight, so pointer,
 * keyboard and assistive activation all take the same path.
 */
export function MenuSubmenu({ label, icon, children }: MenuSubmenuProps) {
  const [open, setOpen] = useState(false);
  return (
    <BaseMenu.SubmenuRoot open={open} onOpenChange={setOpen}>
      <BaseMenu.SubmenuTrigger
        openOnHover
        delay={0}
        closeDelay={80}
        // Like the root trigger, open on the press itself so the nested rows
        // exist as soon as the click returns.
        onMouseDown={(event) => {
          event.preventBaseUIHandler();
          event.preventDefault();
        }}
        onClick={(event) => {
          event.preventBaseUIHandler();
          setOpen(true);
        }}
        className={ITEM_CLASS}
        aria-label={label}
      >
        <span className="flex min-w-0 items-center gap-2">
          {icon ? <MenuIcon icon={icon} /> : null}
          <span className="truncate">{label}</span>
        </span>
        <ChevronRight aria-hidden="true" className="size-3.5 shrink-0" />
      </BaseMenu.SubmenuTrigger>
      <BaseMenu.Portal>
        <BaseMenu.Positioner sideOffset={4} align="start" className="z-50">
          <BaseMenu.Popup className={POPUP_CLASS}>{children}</BaseMenu.Popup>
        </BaseMenu.Positioner>
      </BaseMenu.Portal>
    </BaseMenu.SubmenuRoot>
  );
}

/** Visual divider between destructive and ordinary actions. */
export function MenuSeparator() {
  return <BaseMenu.Separator className="my-1 h-px bg-border" />;
}
