import type {
  CreateRemoteHostRequest,
  UpdateRemoteHostRequest,
} from "@braid/protocol-ts";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import type { HostSwitcherHost } from "./HostSwitcher";

/** What the dialog is about to do to the registry. */
export type RemoteHostDialogMode = "create" | "edit" | "remove";

export type RemoteHostDialogProps = {
  open: boolean;
  mode: RemoteHostDialogMode;
  /** Registry row an edit or a removal applies to. */
  host?: HostSwitcherHost | null;
  onClose?: () => void;
  onCreate?: (request: CreateRemoteHostRequest) => Promise<unknown> | undefined;
  onUpdate?: (
    hostId: string,
    request: UpdateRemoteHostRequest,
  ) => Promise<unknown> | undefined;
  onRemove?: (hostId: string) => Promise<unknown> | undefined;
};

/**
 * Effective origin of an absolute HTTP URL, or `null` when the value is not a
 * URL the registry accepts. `URL` lowercases the host and drops default ports,
 * so `http://host:80` and `http://HOST` compare equal.
 */
function effectiveOrigin(raw: string): string | null {
  try {
    const url = new URL(raw);
    if (url.protocol !== "http:" && url.protocol !== "https:") {
      return null;
    }
    return `${url.protocol}//${url.host}`;
  } catch {
    return null;
  }
}

function errorMessage(cause: unknown): string {
  if (cause instanceof Error && cause.message.length > 0) {
    return cause.message;
  }
  return String(cause);
}

/**
 * Add, edit and remove dialogs for the peer registry. The dialog owns the
 * form state and reports failures inline, so a rejected request keeps the
 * operator's input on screen and the dialog open.
 *
 * A create needs exactly one credential. An edit sends a credential only when
 * the operator supplies one, which preserves the stored secret otherwise, and
 * requires a fresh credential when the base URL moves to another origin so an
 * old token never follows a re-pointed peer.
 */
export function RemoteHostDialog({
  open,
  mode,
  host,
  onClose,
  onCreate,
  onUpdate,
  onRemove,
}: RemoteHostDialogProps) {
  const [displayName, setDisplayName] = useState(host?.displayName ?? "");
  const [baseUrl, setBaseUrl] = useState(host?.baseUrl ?? "");
  const [pairingCode, setPairingCode] = useState("");
  const [token, setToken] = useState("");
  const [credential, setCredential] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const createRequest = (): CreateRemoteHostRequest | string => {
    const pairing = pairingCode.trim();
    const deviceToken = token.trim();
    if (pairing.length > 0 && deviceToken.length > 0) {
      return "Supply either a pairing code or a device token, not both.";
    }
    if (pairing.length === 0 && deviceToken.length === 0) {
      return "A pairing code or a device token is required.";
    }
    const request: CreateRemoteHostRequest = {
      display_name: displayName.trim(),
      base_url: baseUrl.trim(),
    };
    if (pairing.length > 0) {
      request.pairing_code = pairing;
    } else {
      request.token = deviceToken;
    }
    return request;
  };

  const updateRequest = (): UpdateRemoteHostRequest | string => {
    const request: UpdateRemoteHostRequest = {};
    const name = displayName.trim();
    if (name.length > 0 && name !== host?.displayName) {
      request.display_name = name;
    }
    const nextBase = baseUrl.trim();
    const storedBase = (host?.baseUrl ?? "").trim();
    if (nextBase.length > 0 && nextBase !== storedBase) {
      request.base_url = nextBase;
    }
    const supplied = credential.trim();
    if (supplied.length > 0) {
      request.token = supplied;
    }
    const nextOrigin = effectiveOrigin(nextBase);
    const storedOrigin = effectiveOrigin(storedBase);
    if (
      supplied.length === 0 &&
      nextOrigin !== null &&
      storedOrigin !== null &&
      nextOrigin !== storedOrigin
    ) {
      return "A new credential is required when the base URL moves to another origin.";
    }
    if (Object.keys(request).length === 0) {
      return "";
    }
    return request;
  };

  const submit = async () => {
    if (busy) {
      return;
    }
    setError(null);
    if (mode === "remove") {
      if (!host) {
        setError("No remote host selected.");
        return;
      }
      if (!onRemove) {
        setError("Remote host administration is unavailable.");
        return;
      }
      setBusy(true);
      try {
        await onRemove(host.hostId);
        onClose?.();
      } catch (cause) {
        setError(errorMessage(cause));
      } finally {
        setBusy(false);
      }
      return;
    }
    if (mode === "create") {
      if (!onCreate) {
        setError("Remote host administration is unavailable.");
        return;
      }
      const request = createRequest();
      if (typeof request === "string") {
        setError(request);
        return;
      }
      setBusy(true);
      try {
        await onCreate(request);
        onClose?.();
      } catch (cause) {
        setError(errorMessage(cause));
      } finally {
        setBusy(false);
      }
      return;
    }
    if (!host) {
      setError("No remote host selected.");
      return;
    }
    if (!onUpdate) {
      setError("Remote host administration is unavailable.");
      return;
    }
    const request = updateRequest();
    if (typeof request === "string") {
      if (request.length > 0) {
        setError(request);
        return;
      }
      onClose?.();
      return;
    }
    setBusy(true);
    try {
      await onUpdate(host.hostId, request);
      onClose?.();
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setBusy(false);
    }
  };

  const title =
    mode === "create"
      ? "Add remote host"
      : mode === "edit"
        ? "Edit remote host"
        : "Remove remote host";
  const description =
    mode === "create"
      ? "Pair with a peer using a one-time pairing code or its device token."
      : mode === "edit"
        ? "Changes are saved on the local host and the peer is reconnected."
        : "The peer is removed from this host registry. Its stored token is deleted.";

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) {
          onClose?.();
        }
      }}
      title={title}
      description={description}
      className="w-[440px] max-w-[92vw]"
    >
      <form
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        {mode === "remove" ? (
          <p className="text-sm text-foreground">
            Remove {host?.displayName ?? "this host"}?
          </p>
        ) : (
          <>
            <div className="flex flex-col gap-1">
              <label
                className="text-xs text-muted-foreground"
                htmlFor="remote-host-name"
              >
                Display name
              </label>
              <Input
                id="remote-host-name"
                value={displayName}
                autoComplete="off"
                onChange={(event) => setDisplayName(event.target.value)}
              />
            </div>
            <div className="flex flex-col gap-1">
              <label
                className="text-xs text-muted-foreground"
                htmlFor="remote-host-base-url"
              >
                Base URL
              </label>
              <Input
                id="remote-host-base-url"
                value={baseUrl}
                autoComplete="off"
                placeholder="http://127.0.0.1:9101"
                onChange={(event) => setBaseUrl(event.target.value)}
              />
            </div>
            {mode === "create" ? (
              <>
                <div className="flex flex-col gap-1">
                  <label
                    className="text-xs text-muted-foreground"
                    htmlFor="remote-host-pairing-code"
                  >
                    Pairing code
                  </label>
                  <Input
                    id="remote-host-pairing-code"
                    type="password"
                    value={pairingCode}
                    autoComplete="off"
                    onChange={(event) => setPairingCode(event.target.value)}
                  />
                </div>
                <div className="flex flex-col gap-1">
                  <label
                    className="text-xs text-muted-foreground"
                    htmlFor="remote-host-token"
                  >
                    Token
                  </label>
                  <Input
                    id="remote-host-token"
                    type="password"
                    value={token}
                    autoComplete="off"
                    onChange={(event) => setToken(event.target.value)}
                  />
                </div>
              </>
            ) : (
              <div className="flex flex-col gap-1">
                <label
                  className="text-xs text-muted-foreground"
                  htmlFor="remote-host-credential"
                >
                  Secret
                </label>
                <Input
                  id="remote-host-credential"
                  aria-label="Secret (new device token)"
                  type="password"
                  value={credential}
                  autoComplete="off"
                  onChange={(event) => setCredential(event.target.value)}
                />
                <p className="text-xs text-muted-foreground">
                  Leave blank to keep the stored secret.
                </p>
              </div>
            )}
          </>
        )}
        {error ? (
          <p role="alert" className="text-xs text-danger">
            {error}
          </p>
        ) : null}
        <div className="flex justify-end gap-2">
          <Button size="sm" variant="ghost" onClick={() => onClose?.()}>
            Cancel
          </Button>
          <Button
            size="sm"
            type="submit"
            variant={mode === "remove" ? "danger" : "default"}
            disabled={busy}
          >
            {mode === "create"
              ? "Add host"
              : mode === "edit"
                ? "Save"
                : "Remove host"}
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
