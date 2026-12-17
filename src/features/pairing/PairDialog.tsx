import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";

export type PairDialogProps = {
  open: boolean;
  onPair: (pairingCode: string) => Promise<void>;
};

/**
 * Browser pairing dialog. The host sets an HttpOnly session cookie on
 * redemption, so the minted token never touches page storage.
 */
export function PairDialog({ open, onPair }: PairDialogProps) {
  const t = useT();
  const [pairingCode, setPairingCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!pairingCode.trim()) {
      setError(t("Enter the pairing code printed by the host."));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onPair(pairingCode.trim());
    } catch {
      setError(t("Pairing failed. Check the code and try again."));
    }
    setBusy(false);
  };

  return (
    <Dialog
      open={open}
      title={t("Pair this browser")}
      description={t(
        "Enter the one-time code printed by the host. The session cookie stays HttpOnly.",
      )}
      className="w-[380px] max-w-[92vw]"
    >
      <div className="mb-3 flex items-center gap-2">
        <span
          aria-hidden="true"
          className="flex size-8 items-center justify-center rounded-lg border border-accent/30 bg-accent/15 text-sm font-semibold text-accent"
        >
          B
        </span>
        <div className="min-w-0">
          <p className="text-sm font-semibold tracking-tight text-foreground">
            Braid
          </p>
          <p className="text-xs text-muted-foreground">
            {t("Local workbench bridge")}
          </p>
        </div>
      </div>
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => void submit(event)}
      >
        <label className="text-xs text-muted-foreground" htmlFor="pairing-code">
          {t("Pairing code")}
        </label>
        <Input
          id="pairing-code"
          value={pairingCode}
          onChange={(event) => setPairingCode(event.target.value)}
          autoComplete="off"
          placeholder={t("ABCD-EFGH")}
        />
        <Button type="submit" disabled={busy}>
          {t("Pair")}
        </Button>
        {error ? (
          <p className="text-xs text-danger" role="alert">
            {error}
          </p>
        ) : null}
      </form>
    </Dialog>
  );
}
