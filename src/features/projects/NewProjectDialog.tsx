import type { HostCapabilities } from "@braid/protocol-ts";
import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type NewProjectDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Registers the directory; the name is derived from its last path segment. */
  onCreate: (request: { name: string; root_path: string }) => Promise<void>;
  /** Capabilities of the active host, gating the host directory browser. */
  capabilities?: HostCapabilities;
  /** Remote listing surface; present only when the host exposes `/api/fs/list`. */
  remoteFs?: RemoteFsListing;
};

/** Last path segment of a directory, used as the derived project name. */
function lastPathSegment(value: string): string {
  return (
    value
      .replace(/[\\/]+$/, "")
      .split(/[\\/]/)
      .filter(Boolean)
      .pop() ?? ""
  );
}

/** Human-readable text for a rejected project registration. */
function dialogErrorText(error: unknown): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  return typeof error === "string" && error.length > 0
    ? error
    : "Could not create the project.";
}

/**
 * Project registration dialog for hosts without a native directory picker.
 * It offers the host's sandboxed directory browser when that capability exists
 * and always accepts a typed directory path; the project name is derived from
 * the folder's last path segment instead of being typed twice.
 */
export function NewProjectDialog({
  open,
  onOpenChange,
  onCreate,
  capabilities,
  remoteFs,
}: NewProjectDialogProps) {
  const [path, setPath] = useState("");
  const [browsing, setBrowsing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const remoteBrowsing =
    capabilities?.supports_remote_fs === true && remoteFs !== undefined;

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const rootPath = path.trim();
    const name = lastPathSegment(rootPath);
    if (!rootPath) {
      setError("Enter a directory path.");
      return;
    }
    if (!name) {
      setError("Choose a directory that has a name.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onCreate({ name, root_path: rootPath });
      setPath("");
      onOpenChange(false);
    } catch (cause) {
      setError(dialogErrorText(cause));
    }
    setBusy(false);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title="New project"
      description="Register a directory as a project on this host."
    >
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => void submit(event)}
      >
        <label
          className="text-xs text-muted-foreground"
          htmlFor="new-project-path"
        >
          Directory path
        </label>
        <div className="flex gap-1">
          <Input
            id="new-project-path"
            value={path}
            onChange={(event) => {
              setPath(event.target.value);
              setError(null);
            }}
            placeholder="/path/to/project"
            autoComplete="off"
          />
          {remoteBrowsing ? (
            <Button
              type="button"
              variant="outline"
              onClick={() => setBrowsing(true)}
            >
              Browse
            </Button>
          ) : null}
        </div>
        {browsing && remoteFs ? (
          <RemoteDirectoryBrowser
            http={remoteFs}
            onSelect={(selected) => {
              setPath(selected);
              setBrowsing(false);
            }}
            onClose={() => setBrowsing(false)}
          />
        ) : null}
        {error ? (
          <p className="text-xs text-danger" role="alert">
            {error}
          </p>
        ) : null}
        <div className="mt-1 flex justify-end gap-2">
          <Button
            type="button"
            variant="ghost"
            onClick={() => onOpenChange(false)}
          >
            Cancel
          </Button>
          <Button type="submit" disabled={busy}>
            Create project
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
