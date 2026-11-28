import type { AuthTokenInfo } from "@braid/protocol-ts";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";

export type HostSettingsDialogProps = {
  open: boolean;
  /** Paired devices as the host reports them. */
  tokens: AuthTokenInfo[];
  onRevoke?: (tokenId: string) => void;
  onExportDiagnostics?: () => void;
  onClose?: () => void;
};

/**
 * Host settings surfaced in the desktop shell: paired devices with one-click
 * revocation and a redacted diagnostics export.
 */
export function HostSettingsDialog({
  open,
  tokens,
  onRevoke,
  onExportDiagnostics,
  onClose,
}: HostSettingsDialogProps) {
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          onClose?.();
        }
      }}
      title="Device settings"
      description="Paired devices and host diagnostics."
    >
      <div className="flex flex-col gap-3">
        {tokens.length === 0 ? (
          <p className="text-xs text-muted-foreground">No paired devices.</p>
        ) : (
          <ul className="flex flex-col gap-2">
            {tokens.map((token) => (
              <li
                key={token.token_id}
                className="flex items-center justify-between gap-2 rounded-md border border-border p-2"
              >
                <div className="flex min-w-0 flex-col">
                  <span className="truncate text-sm font-medium text-foreground">
                    {token.device_name}
                  </span>
                  <span className="text-xs text-muted-foreground">
                    {token.revoked_at ? "Revoked" : "Active"}
                  </span>
                </div>
                <Button
                  size="sm"
                  variant="danger"
                  aria-label={`Revoke ${token.device_name}`}
                  onClick={() => onRevoke?.(token.token_id)}
                >
                  Revoke
                </Button>
              </li>
            ))}
          </ul>
        )}
        <div className="flex justify-end gap-2">
          <Button
            size="sm"
            variant="outline"
            onClick={() => onExportDiagnostics?.()}
          >
            Export diagnostics
          </Button>
          <Button size="sm" variant="ghost" onClick={() => onClose?.()}>
            Done
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
