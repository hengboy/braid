import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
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

  if (!open) {
    return null;
  }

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
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-zinc-900/20 p-4">
      <div role="dialog" aria-modal="true" aria-labelledby="pair-dialog-title">
        <Card className="w-80">
          <CardHeader>
            <CardTitle id="pair-dialog-title">Pair this browser</CardTitle>
          </CardHeader>
          <CardContent>
            <form
              className="flex flex-col gap-2"
              onSubmit={(event) => void submit(event)}
            >
              <label className="text-xs text-zinc-500" htmlFor="pairing-code">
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
                <p className="text-xs text-red-600" role="alert">
                  {error}
                </p>
              ) : null}
            </form>
          </CardContent>
        </Card>
      </div>
    </div>
  );
}
