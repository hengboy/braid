import { Menu as BaseMenu } from "@base-ui/react/menu";
import { SlidersHorizontal } from "lucide-react";
import { cn } from "@/lib/utils";

export type SidebarView = "inbox" | "folders";

export type SidebarViewMenuProps = {
  mode: SidebarView;
  workingShelf: boolean;
  onModeChange: (mode: SidebarView) => void;
  onWorkingShelfChange: (visible: boolean) => void;
};

const ITEM_CLASS =
  "flex w-full cursor-default items-center justify-between gap-3 rounded-sm px-2 py-1.5 text-left text-xs text-muted-foreground outline-none select-none data-[highlighted]:bg-surface-muted data-[highlighted]:text-foreground";

/**
 * Sidebar view menu. The radio group owns the inbox/folder choice and the
 * checkbox owns the Working shelf; both write through the caller so the chosen
 * view survives a reload.
 */
export function SidebarViewMenu({
  mode,
  workingShelf,
  onModeChange,
  onWorkingShelfChange,
}: SidebarViewMenuProps) {
  return (
    <BaseMenu.Root>
      <BaseMenu.Trigger
        aria-label="View options"
        title="View options"
        className={cn(
          "inline-flex size-7 shrink-0 items-center justify-center rounded-sm text-muted-foreground transition-colors",
          "hover:bg-surface-muted hover:text-foreground",
          "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          "data-[popup-open]:bg-surface-muted data-[popup-open]:text-foreground",
        )}
      >
        <SlidersHorizontal aria-hidden="true" className="size-3.5" />
      </BaseMenu.Trigger>
      <BaseMenu.Portal>
        <BaseMenu.Positioner sideOffset={6} align="end" className="z-50">
          <BaseMenu.Popup
            role="menu"
            aria-label="View options"
            className="min-w-44 rounded-card border border-border-strong bg-surface-raised p-1 text-xs text-foreground shadow-2xl"
          >
            <BaseMenu.Item
              role="menuitemradio"
              aria-checked={mode === "inbox"}
              onClick={() => onModeChange("inbox")}
              className={ITEM_CLASS}
            >
              Inbox
            </BaseMenu.Item>
            <BaseMenu.Item
              role="menuitemradio"
              aria-checked={mode === "folders"}
              onClick={() => onModeChange("folders")}
              className={ITEM_CLASS}
            >
              Folders
            </BaseMenu.Item>
            <BaseMenu.Separator className="my-1 h-px bg-border" />
            <BaseMenu.Item
              role="menuitemcheckbox"
              aria-checked={workingShelf}
              onClick={() => onWorkingShelfChange(!workingShelf)}
              className={ITEM_CLASS}
            >
              Working shelf
            </BaseMenu.Item>
          </BaseMenu.Popup>
        </BaseMenu.Positioner>
      </BaseMenu.Portal>
    </BaseMenu.Root>
  );
}
