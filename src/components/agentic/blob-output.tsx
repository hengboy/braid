import { useState } from "react";
import { useT } from "../../lib/i18n";
import { Button } from "../ui/button";

export type BlobOutputProps = {
  sha256: string;
  label: string;
  getBlob: (sha256: string) => Promise<Blob>;
  /** When supplied, opens the spilled output in a dedicated right-pane tab. */
  onOpenBlob?: (sha256: string, label: string) => void;
};

type BlobState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "ready"; text: string }
  | { status: "error" };

/**
 * Lazily fetches spilled content on demand. Tool output above 256 KiB and
 * turn text above the hot-buffer limit live in the host blob store, so the
 * timeline only carries a digest and preview until the reader expands it.
 */
export function BlobOutput({
  sha256,
  label,
  getBlob,
  onOpenBlob,
}: BlobOutputProps) {
  const t = useT();
  const [state, setState] = useState<BlobState>({ status: "idle" });

  const expand = async () => {
    if (onOpenBlob) {
      onOpenBlob(sha256, label);
      return;
    }
    setState({ status: "loading" });
    try {
      const blob = await getBlob(sha256);
      setState({ status: "ready", text: await blob.text() });
    } catch {
      setState({ status: "error" });
    }
  };

  return (
    <div className="mt-1 flex flex-col gap-1">
      <Button
        variant="outline"
        size="sm"
        className="self-start"
        aria-expanded={state.status === "ready"}
        onClick={() => void expand()}
      >
        {label}
      </Button>
      {state.status === "loading" ? (
        <p className="text-xs text-muted-foreground">{t("Loading output…")}</p>
      ) : null}
      {state.status === "ready" ? (
        <pre className="max-h-64 overflow-auto rounded-md bg-surface-muted p-2 font-mono text-xs whitespace-pre-wrap text-foreground">
          {state.text}
        </pre>
      ) : null}
      {state.status === "error" ? (
        <p className="text-xs text-danger">
          {t("Failed to load spilled output.")}
        </p>
      ) : null}
    </div>
  );
}
