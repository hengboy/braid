import { Menu as BaseMenu } from "@base-ui/react/menu";
import { ChevronRight } from "lucide-react";
import {
  createContext,
  type ReactNode,
  useContext,
  useEffect,
  useState,
} from "react";
import { cn } from "../../lib/utils";

/** Whether the enclosing menu popup is open, so its submenus can reset. */
const MenuOpenContext = createContext(false);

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
}: MenuProps) {
  const [open, setOpen] = useState(false);
  return (
    <BaseMenu.Root open={open} onOpenChange={setOpen}>
      <BaseMenu.Trigger
        aria-label={triggerLabel}
        title={triggerLabel}
        // Replacing the primitive's press handlers keeps opening synchronous:
        // the default press path opens on the next frame, which leaves the
        // action rows missing for a call that reads them right after the click.
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => setOpen(true)}
        className={cn(
          "inline-flex size-5 items-center justify-center rounded-sm text-muted-foreground transition-colors",
          "hover:bg-surface-raised hover:text-foreground",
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
  onClick?: () => void;
};

/** One actionable menu row. */
export function MenuItem({ children, onClick }: MenuItemProps) {
  return (
    <BaseMenu.Item className={ITEM_CLASS} onClick={onClick}>
      {children}
    </BaseMenu.Item>
  );
}

export type MenuSubmenuProps = {
  label: string;
  children: ReactNode;
};

/**
 * A nested menu opened by activating its trigger rather than by hovering, so
 * pointer, keyboard and assistive activation all take the same path.
 */
export function MenuSubmenu({ label, children }: MenuSubmenuProps) {
  const [open, setOpen] = useState(false);
  return (
    <BaseMenu.SubmenuRoot open={open} onOpenChange={setOpen}>
      <BaseMenu.SubmenuTrigger
        openOnHover={false}
        // Like the root trigger, open on the press itself so the nested rows
        // exist as soon as the click returns.
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => setOpen(true)}
        className={ITEM_CLASS}
        aria-label={label}
      >
        <span>{label}</span>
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
