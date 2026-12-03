import { Download, RotateCw } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { SidebarArchitectureWarning } from "./SidebarArchitectureWarning";
import type { UpdateCenter } from "./useUpdateCenter";

export type SidebarUpdatePillProps = {
  center: UpdateCenter;
  /** Opens the ordered provider-then-app update dialog. */
  onOpenUpdateEverything: () => void;
};

/**
 * Desktop-only footer entry for the signed app update. It carries the
 * architecture warning, a failed-release message that never disables the
 * footer, and the app update dialog with release notes, download progress and
 * relaunch. Browser mode renders this component's caller at all.
 */
export function SidebarUpdatePill({
  center,
  onOpenUpdateEverything,
}: SidebarUpdatePillProps) {
  const [open, setOpen] = useState(false);
  const update = center.appUpdate;
  const progressVisible = center.appInstalling || center.appProgress !== null;

  return (
    <>
      <SidebarArchitectureWarning environment={center.environment} />
      {center.environmentError ? (
        <p role="alert" className="mx-2 mb-1 text-[0.65rem] text-danger">
          {center.environmentError}
        </p>
      ) : null}
      {center.appUpdateError ? (
        <p role="alert" className="mx-2 mb-1 text-[0.65rem] text-danger">
          {center.appUpdateError}
        </p>
      ) : null}
      {update ? (
        <div className="mx-2 mb-1 flex flex-col gap-0.5">
          <button
            type="button"
            aria-label="App update"
            onClick={() => setOpen(true)}
            className="flex items-center gap-1 rounded-md border border-border px-2 py-1 text-left text-[0.65rem] text-foreground transition-colors hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            <Download aria-hidden="true" className="size-3 shrink-0" />
            <span>App update · {update.version}</span>
          </button>
          <button
            type="button"
            aria-label="Update everything"
            onClick={onOpenUpdateEverything}
            className="rounded-md px-2 py-1 text-left text-[0.65rem] text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            Update everything
          </button>
        </div>
      ) : null}
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!next) {
            setOpen(false);
          }
        }}
        title="App update"
        description="A signed desktop release downloaded and installed by the shell."
      >
        {update ? (
          <div className="flex flex-col gap-2 text-xs">
            <p className="text-foreground">
              Version {update.version} (installed {update.currentVersion})
            </p>
            {update.releaseNotes ? (
              <p className="max-h-40 overflow-y-auto whitespace-pre-wrap text-muted-foreground">
                {update.releaseNotes}
              </p>
            ) : (
              <p className="text-muted-foreground">
                No release notes were published for this version.
              </p>
            )}
            {progressVisible ? (
              <div
                role="progressbar"
                aria-label="App update download"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={center.appProgress ?? 0}
                className="h-1.5 overflow-hidden rounded-full bg-surface-muted"
              >
                <div
                  className="h-full bg-accent transition-[width]"
                  style={{ width: `${center.appProgress ?? 0}%` }}
                />
              </div>
            ) : null}
            {center.appUpdateError ? (
              <p role="alert" className="text-danger">
                {center.appUpdateError}
              </p>
            ) : null}
            <div className="flex justify-end gap-2">
              <Button size="sm" variant="ghost" onClick={() => setOpen(false)}>
                Close
              </Button>
              <Button
                size="sm"
                variant="secondary"
                disabled={center.appInstalling}
                onClick={() => void center.installAppUpdate()}
              >
                {center.appInstalling ? "Downloading…" : "Download and install"}
              </Button>
              {center.appInstalled ? (
                <Button
                  size="sm"
                  onClick={() => {
                    void center.relaunchApp();
                  }}
                >
                  <RotateCw aria-hidden="true" className="size-3" />
                  Relaunch
                </Button>
              ) : null}
            </div>
          </div>
        ) : null}
      </Dialog>
    </>
  );
}
