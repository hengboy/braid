import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

export type PairDialogProps = {
  open: boolean;
  onPair: (pairingCode: string) => Promise<void>;
};

/**
 * Browser pairing dialog. The host sets an HttpOnly session cookie on
 * redemption, so the minted token never touches page storage.
 */
export function PairDialog({ open, onPair }: PairDialogProps) {
  const [pairingCode, setPairingCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!pairingCode.trim()) {
      setError("Enter the pairing code printed by the host.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onPair(pairingCode.trim());
    } catch {
      setError("Pairing failed. Check the code and try again.");
    }
    setBusy(false);
  };

  return (
    <Dialog
      open={open}
      title="Pair this browser"
      description="Enter the one-time code printed by the host. The session cookie stays HttpOnly."
    >
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => void submit(event)}
      >
        <label className="text-xs text-muted-foreground" htmlFor="pairing-code">
          Pairing code
        </label>
        <Input
          id="pairing-code"
          value={pairingCode}
          onChange={(event) => setPairingCode(event.target.value)}
          autoComplete="off"
          placeholder="ABCD-EFGH"
        />
        <Button type="submit" disabled={busy}>
          Pair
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
