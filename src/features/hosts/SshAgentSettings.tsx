import type {
  SshAgentState,
  SshKeyPolicy,
  SshKeySummary,
  SshSignDecision,
  SshSignRequest,
} from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";

const EMPTY_STATE: SshAgentState = {
  settings: { enabled: false, revision: 0 },
  keys: [],
  known_hosts: [],
  pending_sign_requests: [],
};

type MaybeState = SshAgentState | undefined;

export type SshAgentSettingsProps = {
  state?: SshAgentState;
  onUpdateSettings?: (
    enabled: boolean,
    expectedRevision: number,
  ) => Promise<MaybeState>;
  onGenerateKey?: (input: {
    label: string;
    comment: string;
  }) => Promise<MaybeState>;
  onImportKey?: (input: {
    label: string;
    private_key: string;
    passphrase: string | null;
  }) => Promise<MaybeState>;
  onUpdateKey?: (input: {
    key_id: string;
    label: string | null;
    policy: SshKeyPolicy;
  }) => Promise<MaybeState>;
  onDeleteKey?: (keyId: string) => Promise<MaybeState>;
  onUpsertKnownHost?: (input: {
    host: string;
    public_key: string;
  }) => Promise<MaybeState>;
  onDeleteKnownHost?: (fingerprint: string) => Promise<MaybeState>;
  onRespondSignRequest?: (
    requestId: string,
    decision: SshSignDecision,
  ) => Promise<MaybeState>;
};

function splitList(value: string): string[] {
  return value
    .split(/[\n,]/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

function PolicyEditor({
  keySummary,
  onUpdateKey,
  onError,
}: {
  keySummary: SshKeySummary;
  onUpdateKey?: SshAgentSettingsProps["onUpdateKey"];
  onError: (message: string) => void;
}) {
  const t = useT();
  const [label, setLabel] = useState(keySummary.label);
  const [autoApprove, setAutoApprove] = useState(
    keySummary.policy.auto_approve,
  );
  const [threads, setThreads] = useState(
    keySummary.policy.allowed_thread_ids.join(", "),
  );
  const [repos, setRepos] = useState(
    keySummary.policy.allowed_repos.join(", "),
  );
  const [hosts, setHosts] = useState(
    keySummary.policy.allowed_hosts.join(", "),
  );
  const [maxUses, setMaxUses] = useState(
    keySummary.policy.max_uses === null ||
      keySummary.policy.max_uses === undefined
      ? ""
      : String(keySummary.policy.max_uses),
  );
  const [expiresAt, setExpiresAt] = useState(
    keySummary.policy.expires_at === null ||
      keySummary.policy.expires_at === undefined
      ? ""
      : new Date(keySummary.policy.expires_at).toISOString().slice(0, 16),
  );
  const [saving, setSaving] = useState(false);

  const save = async () => {
    if (!onUpdateKey) {
      return;
    }
    setSaving(true);
    try {
      const parsedUses = maxUses.trim() === "" ? null : Number(maxUses);
      if (
        parsedUses !== null &&
        (!Number.isFinite(parsedUses) || parsedUses < 1)
      ) {
        onError(t("Max uses must be a positive integer."));
        return;
      }
      const parsedExpiry =
        expiresAt.trim() === "" ? null : Date.parse(`${expiresAt}:00`);
      if (parsedExpiry !== null && Number.isNaN(parsedExpiry)) {
        onError(t("Expiry time is invalid."));
        return;
      }
      await onUpdateKey({
        key_id: keySummary.key_id,
        label: label.trim() === "" ? null : label.trim(),
        policy: {
          auto_approve: autoApprove,
          allowed_thread_ids: splitList(threads),
          allowed_repos: splitList(repos),
          allowed_hosts: splitList(hosts),
          expires_at: parsedExpiry,
          max_uses: parsedUses,
        },
      });
    } catch (error) {
      onError(describeError(error, t("Could not save the key policy.")));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="flex flex-col gap-2 rounded-md border border-border p-2">
      <label className="flex items-center gap-2 text-xs">
        <input
          type="checkbox"
          checked={autoApprove}
          onChange={(event) => setAutoApprove(event.target.checked)}
        />
        {t("Auto-approve matching requests")}
      </label>
      <div className="grid grid-cols-2 gap-2">
        <Input
          aria-label={t("Key label")}
          value={label}
          onChange={(event) => setLabel(event.target.value)}
          className="h-7 text-xs"
        />
        <Input
          aria-label={t("Max uses")}
          type="number"
          min={1}
          value={maxUses}
          placeholder={t("Unlimited")}
          onChange={(event) => setMaxUses(event.target.value)}
          className="h-7 text-xs"
        />
        <Input
          aria-label={t("Allowed session ids")}
          value={threads}
          placeholder={t("Allowed session ids")}
          onChange={(event) => setThreads(event.target.value)}
          className="h-7 text-xs"
        />
        <Input
          aria-label={t("Allowed repositories")}
          value={repos}
          placeholder={t("Allowed repositories")}
          onChange={(event) => setRepos(event.target.value)}
          className="h-7 text-xs"
        />
        <Input
          aria-label={t("Allowed hosts")}
          value={hosts}
          placeholder={t("Allowed hosts")}
          onChange={(event) => setHosts(event.target.value)}
          className="h-7 text-xs"
        />
        <Input
          aria-label={t("Expires at")}
          type="datetime-local"
          value={expiresAt}
          onChange={(event) => setExpiresAt(event.target.value)}
          className="h-7 text-xs"
        />
      </div>
      <div className="flex justify-end">
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={saving || !onUpdateKey}
          onClick={() => void save()}
        >
          {t("Save policy")}
        </Button>
      </div>
    </div>
  );
}

export function SshAgentSettings({
  state,
  onUpdateSettings,
  onGenerateKey,
  onImportKey,
  onUpdateKey,
  onDeleteKey,
  onUpsertKnownHost,
  onDeleteKnownHost,
  onRespondSignRequest,
}: SshAgentSettingsProps) {
  const t = useT();
  const [local, setLocal] = useState<SshAgentState | undefined>(state);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [generateLabel, setGenerateLabel] = useState("");
  const [generateComment, setGenerateComment] = useState("");
  const [importLabel, setImportLabel] = useState("");
  const [importPrivateKey, setImportPrivateKey] = useState("");
  const [importPassphrase, setImportPassphrase] = useState("");
  const [hostLabel, setHostLabel] = useState("");
  const [hostPublicKey, setHostPublicKey] = useState("");

  useEffect(() => {
    setLocal(state);
  }, [state]);

  const current = local ?? state ?? EMPTY_STATE;

  const run = async (operation: () => Promise<MaybeState>) => {
    setBusy(true);
    setError(null);
    try {
      const next = await operation();
      if (next) {
        setLocal(next);
      }
    } catch (caught) {
      setError(
        describeError(
          caught,
          t("The SSH agent operation could not be completed."),
        ),
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      data-testid="ssh-agent-settings"
      className="flex flex-col gap-4 text-xs"
    >
      <section className="flex items-start justify-between gap-3 rounded-md border border-border p-3">
        <div className="flex flex-col gap-1">
          <h3 className="text-xs font-semibold text-foreground">
            {t("Built-in SSH agent")}
          </h3>
          <p className="text-[0.65rem] text-muted-foreground">
            {t(
              "Sessions with the signing capability receive a Braid-owned socket. Private keys stay wrapped by the host master key in the system keychain.",
            )}
          </p>
          <span className="text-[0.65rem] text-muted-foreground">
            {t("Status: {status}", {
              status: current.settings.enabled ? t("Enabled") : t("Disabled"),
            })}
          </span>
        </div>
        <Button
          type="button"
          size="sm"
          variant={current.settings.enabled ? "outline" : "default"}
          disabled={busy || !onUpdateSettings}
          onClick={() =>
            void run(
              () =>
                onUpdateSettings?.(
                  !current.settings.enabled,
                  current.settings.revision,
                ) ?? Promise.resolve(undefined),
            )
          }
        >
          {current.settings.enabled
            ? t("Disable SSH agent")
            : t("Enable SSH agent")}
        </Button>
      </section>

      {error ? (
        <p role="alert" className="text-red-500">
          {error}
        </p>
      ) : null}

      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold text-foreground">
          {t("Managed keys")}
        </h3>
        {current.keys.length === 0 ? (
          <p className="text-muted-foreground">
            {t("No managed SSH keys yet.")}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {current.keys.map((keySummary) => (
              <li
                key={keySummary.key_id}
                className="flex flex-col gap-2 rounded-md border border-border p-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="font-medium">{keySummary.label}</span>
                  <Badge>{keySummary.algorithm}</Badge>
                </div>
                <code className="break-all text-[0.65rem] text-muted-foreground">
                  {keySummary.fingerprint}
                </code>
                <code className="break-all text-[0.65rem] text-muted-foreground">
                  {keySummary.public_key}
                </code>
                <div className="flex items-center gap-2 text-[0.65rem] text-muted-foreground">
                  <span>
                    {t("Signatures: {count}", { count: keySummary.use_count })}
                  </span>
                  <span>
                    {keySummary.policy.auto_approve
                      ? t("Auto-approve")
                      : t("Ask every time")}
                  </span>
                </div>
                <PolicyEditor
                  keySummary={keySummary}
                  onUpdateKey={onUpdateKey}
                  onError={setError}
                />
                <div className="flex justify-end">
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={busy || !onDeleteKey}
                    onClick={() =>
                      void run(
                        () =>
                          onDeleteKey?.(keySummary.key_id) ??
                          Promise.resolve(undefined),
                      )
                    }
                  >
                    {t("Delete key")}
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}

        <div className="flex flex-wrap items-center gap-2 rounded-md border border-border p-2">
          <Input
            aria-label={t("New key label")}
            placeholder={t("New key label")}
            value={generateLabel}
            onChange={(event) => setGenerateLabel(event.target.value)}
            className="h-7 min-w-32 flex-1 text-xs"
          />
          <Input
            aria-label={t("New key comment")}
            placeholder={t("New key comment")}
            value={generateComment}
            onChange={(event) => setGenerateComment(event.target.value)}
            className="h-7 min-w-32 flex-1 text-xs"
          />
          <Button
            type="button"
            size="sm"
            disabled={busy || !onGenerateKey || generateLabel.trim() === ""}
            onClick={() =>
              void run(async () => {
                const next = await onGenerateKey?.({
                  label: generateLabel.trim(),
                  comment: generateComment.trim(),
                });
                if (next) {
                  setGenerateLabel("");
                  setGenerateComment("");
                }
                return next;
              })
            }
          >
            {t("Generate key")}
          </Button>
        </div>

        <div className="flex flex-col gap-2 rounded-md border border-border p-2">
          <div className="flex flex-wrap gap-2">
            <Input
              aria-label={t("Import key label")}
              placeholder={t("Import key label")}
              value={importLabel}
              onChange={(event) => setImportLabel(event.target.value)}
              className="h-7 min-w-32 flex-1 text-xs"
            />
            <Input
              aria-label={t("Key passphrase")}
              placeholder={t("Key passphrase")}
              type="password"
              value={importPassphrase}
              onChange={(event) => setImportPassphrase(event.target.value)}
              className="h-7 min-w-32 flex-1 text-xs"
            />
          </div>
          <textarea
            aria-label={t("OpenSSH private key")}
            placeholder={t("Paste an OpenSSH private key")}
            value={importPrivateKey}
            onChange={(event) => setImportPrivateKey(event.target.value)}
            className="min-h-16 rounded-sm border border-border bg-background p-2 font-mono text-[0.65rem]"
          />
          <div className="flex justify-end">
            <Button
              type="button"
              size="sm"
              disabled={
                busy ||
                !onImportKey ||
                importLabel.trim() === "" ||
                importPrivateKey.trim() === ""
              }
              onClick={() =>
                void run(async () => {
                  const next = await onImportKey?.({
                    label: importLabel.trim(),
                    private_key: importPrivateKey.trim(),
                    passphrase:
                      importPassphrase.trim() === "" ? null : importPassphrase,
                  });
                  if (next) {
                    setImportLabel("");
                    setImportPrivateKey("");
                    setImportPassphrase("");
                  }
                  return next;
                })
              }
            >
              {t("Import key")}
            </Button>
          </div>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold text-foreground">
          {t("Trusted host keys")}
        </h3>
        {current.known_hosts.length === 0 ? (
          <p className="text-muted-foreground">
            {t("No trusted host fingerprints yet.")}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {current.known_hosts.map((host) => (
              <li
                key={host.fingerprint}
                className="flex items-start justify-between gap-2 rounded-md border border-border p-2"
              >
                <div className="flex min-w-0 flex-col gap-1">
                  <span className="font-medium">
                    {host.host ?? t("Unnamed host")}
                  </span>
                  <code className="break-all text-[0.65rem] text-muted-foreground">
                    {host.fingerprint}
                  </code>
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  disabled={busy || !onDeleteKnownHost}
                  onClick={() =>
                    void run(
                      () =>
                        onDeleteKnownHost?.(host.fingerprint) ??
                        Promise.resolve(undefined),
                    )
                  }
                >
                  {t("Forget")}
                </Button>
              </li>
            ))}
          </ul>
        )}
        <div className="flex flex-wrap items-center gap-2 rounded-md border border-border p-2">
          <Input
            aria-label={t("Host label")}
            placeholder={t("Host label")}
            value={hostLabel}
            onChange={(event) => setHostLabel(event.target.value)}
            className="h-7 min-w-28 flex-1 text-xs"
          />
          <Input
            aria-label={t("Host public key")}
            placeholder={t("ssh-ed25519 AAAA...")}
            value={hostPublicKey}
            onChange={(event) => setHostPublicKey(event.target.value)}
            className="h-7 min-w-48 flex-1 text-xs"
          />
          <Button
            type="button"
            size="sm"
            disabled={busy || !onUpsertKnownHost || hostPublicKey.trim() === ""}
            onClick={() =>
              void run(async () => {
                const next = await onUpsertKnownHost?.({
                  host: hostLabel.trim(),
                  public_key: hostPublicKey.trim(),
                });
                if (next) {
                  setHostLabel("");
                  setHostPublicKey("");
                }
                return next;
              })
            }
          >
            {t("Trust host key")}
          </Button>
        </div>
      </section>

      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold text-foreground">
          {t("Pending signing requests")}
        </h3>
        {current.pending_sign_requests.length === 0 ? (
          <p className="text-muted-foreground">
            {t("No pending signing requests.")}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {current.pending_sign_requests.map((request) => (
              <li
                key={request.request_id}
                className="flex flex-col gap-2 rounded-md border border-border p-2"
              >
                <SshSignRequestSummary request={request} />
                <div className="flex flex-wrap justify-end gap-2">
                  <Button
                    type="button"
                    size="sm"
                    disabled={busy || !onRespondSignRequest}
                    onClick={() =>
                      void run(
                        () =>
                          onRespondSignRequest?.(
                            request.request_id,
                            "approve_once",
                          ) ?? Promise.resolve(undefined),
                      )
                    }
                  >
                    {t("Approve once")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy || !onRespondSignRequest}
                    onClick={() =>
                      void run(
                        () =>
                          onRespondSignRequest?.(
                            request.request_id,
                            "approve_always",
                          ) ?? Promise.resolve(undefined),
                      )
                    }
                  >
                    {t("Always allow")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={busy || !onRespondSignRequest}
                    onClick={() =>
                      void run(
                        () =>
                          onRespondSignRequest?.(request.request_id, "deny") ??
                          Promise.resolve(undefined),
                      )
                    }
                  >
                    {t("Deny")}
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}

function SshSignRequestSummary({ request }: { request: SshSignRequest }) {
  const t = useT();
  return (
    <div className="flex flex-col gap-1">
      <span className="font-medium">
        {t("Sign with {key}", { key: request.key_label })}
      </span>
      <span className="text-[0.65rem] text-muted-foreground">
        {request.reason === "unknown_host_key"
          ? t("Unknown host key — confirm the fingerprint before trusting it.")
          : t("No auto-approval policy matched this request.")}
      </span>
      <code className="break-all text-[0.65rem] text-muted-foreground">
        {request.fingerprint}
      </code>
      {request.host_fingerprint ? (
        <code className="break-all text-[0.65rem] text-muted-foreground">
          {t("Host key: {fingerprint}", {
            fingerprint: request.host_fingerprint,
          })}
        </code>
      ) : null}
      <span className="text-[0.65rem] text-muted-foreground">
        {t("Session: {thread}", { thread: request.thread_id })}
      </span>
      {request.repo_path ? (
        <code className="break-all text-[0.65rem] text-muted-foreground">
          {request.repo_path}
        </code>
      ) : null}
      <code className="break-all text-[0.65rem] text-muted-foreground">
        {request.data_sha256.slice(0, 16)}…
      </code>
    </div>
  );
}

export type SshSignApprovalDialogProps = {
  requests: SshSignRequest[];
  onRespond: (
    requestId: string,
    decision: SshSignDecision,
  ) => Promise<unknown> | unknown;
};

export function SshSignApprovalDialog({
  requests,
  onRespond,
}: SshSignApprovalDialogProps) {
  const t = useT();
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (requests.length === 0) {
    return null;
  }
  const respond = async (requestId: string, decision: SshSignDecision) => {
    setBusyId(requestId);
    setError(null);
    try {
      await onRespond(requestId, decision);
    } catch (caught) {
      setError(
        describeError(caught, t("Could not answer the SSH signing request.")),
      );
    } finally {
      setBusyId(null);
    }
  };
  return (
    <Dialog
      open
      title={t("SSH agent signing request")}
      description={t(
        "An isolated session is asking Braid to sign with a managed key.",
      )}
      className="w-[min(34rem,92vw)]"
      bodyClassName="flex max-h-[60vh] flex-col gap-3 overflow-y-auto"
    >
      {error ? (
        <p role="alert" className="text-xs text-red-500">
          {error}
        </p>
      ) : null}
      {requests.map((request) => (
        <div
          key={request.request_id}
          data-testid="ssh-sign-approval-request"
          className="flex flex-col gap-3 rounded-md border border-border p-3 text-xs"
        >
          <SshSignRequestSummary request={request} />
          <div className="flex flex-wrap justify-end gap-2">
            {(
              [
                ["approve_once", "Approve once"],
                ["approve_always", "Always allow"],
                ["deny", "Deny"],
              ] as const
            ).map(([decision, label]) => (
              <Button
                key={decision}
                type="button"
                size="sm"
                variant={decision === "deny" ? "ghost" : "default"}
                disabled={busyId === request.request_id}
                onClick={() => void respond(request.request_id, decision)}
              >
                {t(label)}
              </Button>
            ))}
          </div>
        </div>
      ))}
    </Dialog>
  );
}
