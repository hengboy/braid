import type { FsListResponse } from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

/** Sandboxed listing surface backed by `GET /api/fs/list`. */
export type RemoteFsListing = {
  listFs(path?: string): Promise<FsListResponse>;
};

export type RemoteDirectoryBrowserProps = {
  http: RemoteFsListing;
  /** Receives the absolute path of the directory shown when the reader selects. */
  onSelect: (path: string) => void;
  onClose: () => void;
};

/**
 * Browses the remote host's allowed project roots. The empty virtual root lists
 * every allowed root as a directory entry; deeper listings render real entries.
 * Only directories navigate, and selecting reports the directory currently
 * shown, so the reader confirms a folder rather than a file.
 */
export function RemoteDirectoryBrowser({
  http,
  onSelect,
  onClose,
}: RemoteDirectoryBrowserProps) {
  const t = useT();
  const [listing, setListing] = useState<FsListResponse | null>(null);
  const [path, setPath] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const next = await http.listFs();
        if (!cancelled) {
          setListing(next);
          setPath(next.current_path);
        }
      } catch {
        if (!cancelled) {
          setError("Could not list the remote directories.");
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [http]);

  const navigate = async (target: string) => {
    // The clicked directory becomes the selectable path immediately so a
    // reader can confirm it without waiting for the listing round trip.
    setPath(target);
    setLoading(true);
    setError(null);
    try {
      setListing(await http.listFs(target));
    } catch {
      setError("Could not list the remote directories.");
    } finally {
      setLoading(false);
    }
  };

  const currentPath = path;
  const entries = listing?.entries ?? [];
  const parentPath = listing?.parent_path ?? null;

  return (
    <section
      aria-label={t("Remote directories")}
      className="flex flex-col gap-2 rounded-card border border-border bg-surface-raised p-2"
    >
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-xs font-semibold text-foreground">
          {t("Remote directories")}
        </h3>
        <Button variant="ghost" size="sm" onClick={onClose}>
          {t("Close")}
        </Button>
      </div>
      <p className="truncate text-xs text-muted-foreground" role="status">
        {currentPath === "" ? t("Allowed roots") : currentPath}
      </p>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {t(error)}
        </p>
      ) : null}
      {loading ? (
        <p className="text-xs text-muted-foreground">{t("Loading…")}</p>
      ) : (
        <ul className="flex max-h-64 flex-col gap-1 overflow-y-auto">
          {parentPath ? (
            <li>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => void navigate(parentPath)}
              >
                {t("Up")}
              </Button>
            </li>
          ) : null}
          {entries.map((entry) =>
            entry.kind === "directory" ? (
              <li key={entry.path}>
                <button
                  type="button"
                  onClick={() => void navigate(entry.path)}
                  className={cn(
                    "w-full truncate rounded-md px-2 py-1 text-left text-sm text-foreground",
                    "hover:bg-surface-muted",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                  )}
                >
                  {entry.name}
                </button>
              </li>
            ) : (
              <li key={entry.path}>
                <span className="block truncate px-2 py-1 text-sm text-muted-foreground">
                  {entry.name}
                </span>
              </li>
            ),
          )}
          {!loading && entries.length === 0 && !error ? (
            <li className="px-2 py-1 text-xs text-muted-foreground">
              {t("No directories here.")}
            </li>
          ) : null}
        </ul>
      )}
      <Button
        variant="secondary"
        size="sm"
        disabled={currentPath === ""}
        onClick={() => onSelect(currentPath)}
      >
        {t("Select this folder")}
      </Button>
    </section>
  );
}
