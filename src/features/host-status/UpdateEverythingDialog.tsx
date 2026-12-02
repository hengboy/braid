import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import type { AppUpdateInfo } from "@/platform";
import type { ProviderUpdateRow } from "./useUpdateCenter";

export type UpdateEverythingDialogProps = {
  open: boolean;
  onClose: () => void;
  providers: ProviderUpdateRow[];
  appUpdate: AppUpdateInfo | null;
  running: boolean;
  error: string | null;
  onRun: () => Promise<unknown> | unknown;
};

/**
 * One ordered update pass: every selected behind provider runs sequentially to
 * completion, and the desktop app install starts only after all of them
 * succeeded. A provider failure keeps the app install from starting and shows
 * the bounded failure text here.
 */
export function UpdateEverythingDialog({
  open,
  onClose,
  providers,
  appUpdate,
  running,
  error,
  onRun,
}: UpdateEverythingDialogProps) {
  const [started, setStarted] = useState(false);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          setStarted(false);
          onClose();
        }
      }}
      title="Update everything"
      description="Provider updates run one at a time; the app update installs only after every provider succeeded."
    >
      <div className="flex flex-col gap-2 text-xs">
        {providers.length === 0 ? (
          <p className="text-muted-foreground">No selected provider updates.</p>
        ) : (
          <ul className="flex flex-col gap-1">
            {providers.map((provider) => (
              <li
                key={provider.provider_id}
                className="flex items-center justify-between gap-2 rounded-md border border-border px-2 py-1"
              >
                <span className="truncate text-foreground">
                  {provider.display_name}
                </span>
                <span className="shrink-0 text-muted-foreground">
                  {provider.installed_version ?? "unknown"} →{" "}
                  {provider.latest_version ?? "unknown"}
                </span>
              </li>
            ))}
          </ul>
        )}
        <p className="text-muted-foreground">
          {appUpdate
            ? `Desktop app ${appUpdate.currentVersion} → ${appUpdate.version}`
            : "No desktop app update is available."}
        </p>
        {error ? (
          <p role="alert" className="whitespace-pre-wrap text-danger">
            {error}
          </p>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="ghost" onClick={onClose}>
            Close
          </Button>
          <Button
            size="sm"
            disabled={running}
            onClick={() => {
              setStarted(true);
              void onRun();
            }}
          >
            {running || started ? "Running…" : "Run updates"}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
