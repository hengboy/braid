import { X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useT } from "@/lib/i18n";
import {
  type ApprovalPopoverEntry,
  getPlatform,
  type Platform,
} from "@/platform";

/** Fixed card width the shell sizes its borderless window to. */
const POPOVER_WIDTH = 360;

/** Runs one native call and swallows a rejection: the card has no error state. */
function callPlatform(
  call: (platform: Platform) => Promise<void> | undefined,
): void {
  void getPlatform()
    .then((platform) => call(platform))
    .catch(() => {
      // A rejected invoke leaves the popover as it is.
    });
}

/**
 * The approval reminder card rendered in its own borderless desktop window.
 * The window is never the key window, so nothing here relies on keyboard focus:
 * the pointer holds the auto-dismiss countdown, a row opens that session and the
 * close control hides the card. Native failures stay silent.
 */
export function ApprovalPopover() {
  const t = useT();
  const [entries, setEntries] = useState<ApprovalPopoverEntry[]>([]);
  const [loaded, setLoaded] = useState(false);
  const cardRef = useRef<HTMLElement | null>(null);

  // The shell shows the window before this page mounts, so the current entry
  // list is read from the shell rather than passed through the URL.
  useEffect(() => {
    let active = true;
    void getPlatform()
      .then(async (platform) => {
        const state = await platform.getApprovalPopoverState();
        if (!active) {
          return;
        }
        setEntries(state);
        setLoaded(true);
        if (state.length === 0) {
          await platform.hideApprovalPopover();
        }
      })
      .catch(() => {
        if (active) {
          setLoaded(true);
        }
      });
    return () => {
      active = false;
    };
  }, []);

  // The window is created tall enough for every row, then shrunk to the card
  // that actually rendered. A window left taller than its card would keep an
  // invisible strip above other applications and swallow their clicks.
  useLayoutEffect(() => {
    const card = cardRef.current;
    if (!card) {
      return;
    }
    const height = card.getBoundingClientRect().height;
    if (height > 0) {
      callPlatform((platform) => platform.resizeApprovalPopover(height));
    }
  }, [entries]);

  if (!loaded || entries.length === 0) {
    return null;
  }

  return (
    <aside
      ref={cardRef}
      data-testid="approval-popover"
      aria-label={t("Pending approvals")}
      className="rounded-xl border border-border bg-background/95 shadow-xl backdrop-blur"
      style={{ width: POPOVER_WIDTH }}
      onMouseEnter={() =>
        callPlatform((platform) => platform.holdApprovalPopover(true))
      }
      onMouseLeave={() =>
        callPlatform((platform) => platform.holdApprovalPopover(false))
      }
    >
      <header className="flex items-center justify-between gap-2 px-3 pt-2 pb-1">
        <span className="text-xs font-medium text-muted-foreground tabular-nums">
          {entries.length === 1
            ? t("{count} pending approval", { count: entries.length })
            : t("{count} pending approvals", { count: entries.length })}
        </span>
        <button
          type="button"
          aria-label={t("Close approval reminders")}
          onClick={() =>
            callPlatform((platform) => platform.hideApprovalPopover())
          }
          className="flex size-6 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          <X className="size-3.5" aria-hidden="true" />
        </button>
      </header>
      <ul className="flex flex-col gap-0.5 px-1 pb-1">
        {entries.map((entry, index) => {
          const title = entry.title.trim();
          // A thread the workbench has not loaded still names its action.
          const primary = title || entry.detail;
          return (
            <li key={`${entry.hostId}:${entry.threadId}:${index}`}>
              <button
                type="button"
                onClick={() =>
                  callPlatform((platform) =>
                    platform.openApprovalPopoverEntry({
                      hostId: entry.hostId,
                      threadId: entry.threadId,
                      projectId: entry.projectId,
                    }),
                  )
                }
                title={title ? `${title} · ${entry.hostName}` : entry.hostName}
                className="flex w-full flex-col gap-0.5 rounded-lg px-2 py-1 text-left transition-colors hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-2 focus-visible:outline-focus"
              >
                <span className="truncate text-sm font-medium text-foreground">
                  {primary}
                </span>
                <span className="truncate text-xs text-muted-foreground">
                  <span className="text-foreground/70">{entry.hostName}</span>
                  {title ? <span> · {entry.detail}</span> : null}
                </span>
              </button>
            </li>
          );
        })}
      </ul>
    </aside>
  );
}
