import type {
  SshAgentState,
  SshKeyPolicy,
  SshKeySummary,
  SshKnownHostSummary,
  SshSignDecision,
  SshSignRequest,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Clock,
  Copy,
  Globe,
  Info,
  KeyRound,
  Lock,
  type LucideIcon,
  Plus,
  Shield,
  ShieldCheck,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { describeError } from "@/lib/errors";
import { type Translate, useI18n, useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type AlwaysAllowEffect,
  addPolicyListValue,
  alwaysAllowEffects,
  findDuplicateKnownHost,
  formatCountdown,
  formatDate,
  formatDateTime,
  isUnknownHostRequest,
  type PolicyDraft,
  type PolicyDraftError,
  pendingRequestDeadline,
  pendingRequestRemainingMs,
  pendingRequestsForKey,
  policyDraftFromKey,
  policySummary,
  repoBasename,
  sshKeyStatus,
  validateHostPublicKey,
  validateImportPrivateKey,
  validateKeyLabel,
  validatePolicyDraft,
} from "./sshAgentModel";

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

type TabId = "keys" | "hosts" | "pending";

type NoticeTone = "success" | "info" | "warn" | "danger";

type Notice = { tone: NoticeTone; text: string };

type ModalState =
  | { kind: "generate" }
  | { kind: "import" }
  | { kind: "add-host" }
  | { kind: "info" }
  | { kind: "disable" }
  | { kind: "delete-key"; keyId: string }
  | { kind: "forget-host"; fingerprint: string }
  | { kind: "always-allow"; requestId: string }
  | null;

const NOTICE_TONES: Record<NoticeTone, string> = {
  success: "border-success/30 bg-success-surface text-success",
  info: "border-accent/30 bg-accent/10 text-foreground",
  warn: "border-warning/30 bg-warning-surface text-warning",
  danger: "border-danger/30 bg-danger-surface text-danger",
};

const NOTE_TONES = {
  info: "border-accent/25 bg-accent/10 text-foreground",
  warn: "border-warning/30 bg-warning-surface text-warning",
  danger: "border-danger/30 bg-danger-surface text-danger",
} as const;

const SECURITY_STEPS = [
  {
    title: "Session isolation",
    description:
      "Only isolated sessions with the Signing capability receive the Braid-owned SSH_AUTH_SOCK; SSH agent forwarding is rejected.",
  },
  {
    title: "On-host encryption",
    description:
      "Generated and imported private keys are wrapped with the host master key in the system keychain before storage; plaintext never touches disk and is never sent to sessions or remote devices.",
  },
  {
    title: "Policy, then trust",
    description:
      "Expiry, use limit and host/repository/session allowlists deny immediately when unmet; an untrusted host key always asks first; otherwise the key's auto-approve or ask-every-time setting applies.",
  },
  {
    title: "Timeout denies",
    description:
      "Pending requests are denied automatically after 120 seconds (fail closed) and the requesting session receives a signing failure.",
  },
] as const;

function policyDraftErrorSource(error: PolicyDraftError): string {
  switch (error) {
    case "label_required":
      return "Enter a display name.";
    case "label_too_long":
      return "Display names can be at most 80 characters.";
    case "max_uses_invalid":
      return "Max uses must be a positive integer.";
    case "expires_at_invalid":
      return "Expiry time is invalid.";
  }
}

function alwaysAllowEffectText(
  effect: AlwaysAllowEffect,
  t: Translate,
): string {
  switch (effect.kind) {
    case "trust_host":
      return t(
        "Trust host key {fingerprint} and add it to Trusted hosts (no label)",
        { fingerprint: effect.hostFingerprint },
      );
    case "enable_auto_approve":
      return t("Turn on “Auto-approve” for key “{key}”", {
        key: effect.keyLabel,
      });
    case "append_thread":
      return t("Add session {thread} to the key's allowed sessions", {
        thread: effect.threadId,
      });
    case "append_host":
      return t("Add host {host} to the key's allowed hosts", {
        host: effect.host,
      });
  }
}

function NoticeBanner({
  notice,
  onDismiss,
}: {
  notice: Notice;
  onDismiss: () => void;
}) {
  const t = useT();
  const Icon =
    notice.tone === "success"
      ? CheckCircle2
      : notice.tone === "warn"
        ? Clock
        : notice.tone === "danger"
          ? AlertTriangle
          : Info;
  return (
    <div
      role={notice.tone === "danger" ? "alert" : "status"}
      className={cn(
        "flex items-start gap-2 rounded-lg border px-3 py-2 text-xs",
        NOTICE_TONES[notice.tone],
      )}
    >
      <Icon aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      <div className="min-w-0 flex-1 break-words">{notice.text}</div>
      <button
        type="button"
        aria-label={t("Dismiss notice")}
        title={t("Dismiss notice")}
        onClick={onDismiss}
        className="inline-flex size-5 shrink-0 items-center justify-center rounded-md hover:bg-surface-muted/60 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <X aria-hidden="true" className="size-3.5" />
      </button>
    </div>
  );
}

function ModalNote({
  tone = "info",
  children,
}: {
  tone?: "info" | "warn" | "danger";
  children: ReactNode;
}) {
  const Icon = tone === "info" ? Info : AlertTriangle;
  return (
    <div
      className={cn(
        "flex items-start gap-2 rounded-lg border px-2.5 py-2 text-[11px] leading-snug",
        NOTE_TONES[tone],
      )}
    >
      <Icon aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

function EmptyState({
  icon: Icon,
  title,
  description,
  children,
}: {
  icon: LucideIcon;
  title: string;
  description: string;
  children?: ReactNode;
}) {
  return (
    <div className="flex flex-col items-center justify-center gap-1.5 rounded-card border border-border bg-surface-raised px-5 py-8 text-center">
      <span
        aria-hidden="true"
        className="mb-1 flex size-9 items-center justify-center rounded-lg bg-surface-muted text-muted-foreground"
      >
        <Icon className="size-4" />
      </span>
      <h3 className="text-[13px] font-semibold text-foreground">{title}</h3>
      <p className="max-w-sm text-[11px] leading-relaxed text-muted-foreground">
        {description}
      </p>
      {children ? (
        <div className="mt-2 flex flex-wrap items-center justify-center gap-1.5">
          {children}
        </div>
      ) : null}
    </div>
  );
}

function PolicyEditor({
  draft,
  hosts,
  busy,
  saving,
  canUpdate,
  canDelete,
  error,
  onChange,
  onSave,
  onCancel,
  onDelete,
}: {
  draft: PolicyDraft;
  hosts: SshKnownHostSummary[];
  busy: boolean;
  saving: boolean;
  canUpdate: boolean;
  canDelete: boolean;
  error: string | null;
  onChange: (next: PolicyDraft) => void;
  onSave: () => void;
  onCancel: () => void;
  onDelete: () => void;
}) {
  const t = useT();
  const trustedHostNames = Array.from(
    new Set(
      hosts
        .map((host) => host.host?.trim() ?? "")
        .filter((host) => host.length > 0),
    ),
  );
  const approvalChoices = [
    {
      value: false,
      title: "Ask every time",
      description: "Every signing request waits for your manual approval.",
    },
    {
      value: true,
      title: "Auto-approve when conditions match",
      description:
        "Signs without asking when scope, use limit, expiry and trusted host all match; a new host still needs confirmation first.",
    },
  ] as const;
  return (
    <div className="mt-3 flex flex-col gap-3 border-t border-border pt-3">
      <div className="grid gap-2.5 sm:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-1">
          <span className="text-[11px] font-medium text-foreground">
            {t("Display name")}
          </span>
          <Input
            aria-label={t("Display name")}
            value={draft.label}
            maxLength={80}
            placeholder={t("e.g. GitHub · Work")}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, label: event.target.value })
            }
          />
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
            {t("Max uses")}
            <em className="font-normal text-[10px] text-muted-foreground not-italic">
              {t("Leave blank for unlimited")}
            </em>
          </span>
          <Input
            aria-label={t("Max uses")}
            type="number"
            min={1}
            step={1}
            value={draft.maxUses}
            placeholder={t("Unlimited")}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, maxUses: event.target.value })
            }
          />
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
            {t("Expires at")}
            <em className="font-normal text-[10px] text-muted-foreground not-italic">
              {t("Leave blank for no expiration")}
            </em>
          </span>
          <Input
            aria-label={t("Expires at")}
            type="datetime-local"
            value={draft.expiresAt}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, expiresAt: event.target.value })
            }
          />
        </div>
      </div>
      <fieldset className="m-0 min-w-0 border-0 p-0">
        <legend className="mb-1 p-0 text-[11px] font-medium text-foreground">
          {t("Approval mode")}
        </legend>
        <div className="grid gap-2 sm:grid-cols-2">
          {approvalChoices.map((choice) => {
            const selected = draft.autoApprove === choice.value;
            return (
              <label
                key={choice.title}
                className={cn(
                  "flex items-start gap-2 rounded-lg border p-2 text-left transition-colors focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-focus",
                  selected
                    ? "border-accent/50 bg-accent/8"
                    : "border-border bg-surface-raised hover:border-border-strong",
                  busy && "cursor-not-allowed opacity-45",
                )}
              >
                <input
                  type="radio"
                  name="ssh-key-approval-mode"
                  className="sr-only"
                  checked={selected}
                  disabled={busy}
                  onChange={() =>
                    onChange({ ...draft, autoApprove: choice.value })
                  }
                />
                <span
                  aria-hidden="true"
                  className={cn(
                    "mt-0.5 flex size-3.5 shrink-0 items-center justify-center rounded-full border",
                    selected
                      ? "border-accent bg-accent text-accent-foreground"
                      : "border-border-strong bg-surface",
                  )}
                >
                  {selected ? <Check className="size-2.5" /> : null}
                </span>
                <span className="min-w-0">
                  <b className="block text-[11.5px] font-semibold leading-snug text-foreground">
                    {t(choice.title)}
                  </b>
                  <span className="mt-0.5 block text-[10.5px] leading-snug text-muted-foreground">
                    {t(choice.description)}
                  </span>
                </span>
              </label>
            );
          })}
        </div>
      </fieldset>
      <div className="grid gap-2.5 sm:grid-cols-3">
        <div className="flex min-w-0 flex-col gap-1">
          <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
            {t("Allowed hosts")}
            <em className="font-normal text-[10px] text-muted-foreground not-italic">
              {t("Leave blank for any trusted host")}
            </em>
          </span>
          <Input
            aria-label={t("Allowed hosts")}
            value={draft.allowedHosts}
            placeholder={t("github.com, gitlab.com")}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, allowedHosts: event.target.value })
            }
          />
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
            {t("Allowed repositories")}
            <em className="font-normal text-[10px] text-muted-foreground not-italic">
              {t("Leave blank for any repository")}
            </em>
          </span>
          <Input
            aria-label={t("Allowed repositories")}
            value={draft.allowedRepos}
            placeholder={t("/Users/you/project")}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, allowedRepos: event.target.value })
            }
          />
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
            {t("Allowed sessions")}
            <em className="font-normal text-[10px] text-muted-foreground not-italic">
              {t("Leave blank for any session")}
            </em>
          </span>
          <Input
            aria-label={t("Allowed sessions")}
            value={draft.allowedThreads}
            placeholder={t("th_7Kq2x, th_ab12c")}
            className="h-8 text-xs"
            disabled={busy}
            onChange={(event) =>
              onChange({ ...draft, allowedThreads: event.target.value })
            }
          />
        </div>
      </div>
      {trustedHostNames.length > 0 ? (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="text-[10.5px] text-muted-foreground">
            {t("Quick add trusted host:")}
          </span>
          {trustedHostNames.map((host) => (
            <button
              key={host}
              type="button"
              disabled={busy}
              onClick={() =>
                onChange({
                  ...draft,
                  allowedHosts: addPolicyListValue(draft.allowedHosts, host),
                })
              }
              className="text-[10.5px] font-medium text-accent hover:text-foreground hover:underline disabled:cursor-not-allowed disabled:opacity-45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              {`+ ${host}`}
            </button>
          ))}
        </div>
      ) : null}
      {error ? (
        <p role="alert" className="text-[11px] text-danger">
          {error}
        </p>
      ) : null}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3">
        <Button
          type="button"
          size="sm"
          variant="ghost"
          className="text-danger hover:bg-danger-surface hover:text-danger"
          disabled={busy || !canDelete}
          onClick={onDelete}
        >
          <Trash2 aria-hidden="true" className="size-3.5" />
          {t("Delete key")}
        </Button>
        <div className="ml-auto flex items-center gap-1.5">
          <Button
            type="button"
            size="sm"
            variant="ghost"
            disabled={busy}
            onClick={onCancel}
          >
            {t("Cancel")}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={busy || !canUpdate}
            onClick={onSave}
          >
            {saving ? t("Saving…") : t("Save policy")}
          </Button>
        </div>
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
  const { language } = useI18n();
  const locale = language === "zh" ? "zh-CN" : "en-US";
  const [local, setLocal] = useState<SshAgentState | undefined>(state);
  const [tab, setTab] = useState<TabId>("keys");
  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [modal, setModal] = useState<ModalState>(null);
  const [modalError, setModalError] = useState<string | null>(null);
  const [editingKeyId, setEditingKeyId] = useState<string | null>(null);
  const [draft, setDraft] = useState<PolicyDraft | null>(null);
  const [editError, setEditError] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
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
  const pendingCount = current.pending_sign_requests.length;
  const hasExpiringKey = current.keys.some((key) => {
    const expiresAt = key.policy.expires_at ?? null;
    return expiresAt !== null && Number.isFinite(expiresAt);
  });
  const shouldTickClock = pendingCount > 0 || hasExpiringKey;

  useEffect(() => {
    if (!shouldTickClock) {
      return;
    }
    setNowMs(Date.now());
    const handle = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(handle);
  }, [shouldTickClock]);

  useEffect(() => {
    if (
      editingKeyId !== null &&
      !current.keys.some((key) => key.key_id === editingKeyId)
    ) {
      setEditingKeyId(null);
      setDraft(null);
      setEditError(null);
    }
  }, [current.keys, editingKeyId]);

  const readOnly =
    !onUpdateSettings &&
    !onGenerateKey &&
    !onImportKey &&
    !onUpdateKey &&
    !onDeleteKey &&
    !onUpsertKnownHost &&
    !onDeleteKnownHost &&
    !onRespondSignRequest;

  const showError = (message: string) => {
    setNotice({ tone: "danger", text: message });
  };

  const openModal = (next: ModalState) => {
    setNotice(null);
    setModalError(null);
    setModal(next);
  };

  const closeModal = () => {
    if (busy !== null) {
      return;
    }
    setModal(null);
    setModalError(null);
  };

  const copyText = async (text: string, what: string) => {
    setNotice(null);
    const clipboard =
      typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) {
      showError(t("Clipboard is unavailable; copy the value manually."));
      return;
    }
    try {
      await clipboard.writeText(text);
      setNotice({
        tone: "success",
        text: t("{what} copied to the clipboard.", { what }),
      });
    } catch (caught) {
      showError(describeError(caught, t("Could not copy to the clipboard.")));
    }
  };

  const enableAgent = async () => {
    if (!onUpdateSettings || busy !== null) {
      return;
    }
    setNotice(null);
    setModalError(null);
    setBusy("toggle");
    try {
      const next = await onUpdateSettings(true, current.settings.revision);
      if (next) {
        setLocal(next);
      }
      setNotice({
        tone: "success",
        text: t(
          "Built-in SSH Agent enabled. Sessions with the Signing capability can now request signatures.",
        ),
      });
    } catch (caught) {
      showError(
        describeError(caught, t("Could not update the SSH Agent settings.")),
      );
    } finally {
      setBusy(null);
    }
  };

  const handleSwitch = () => {
    if (!onUpdateSettings || busy !== null || readOnly) {
      return;
    }
    if (current.settings.enabled) {
      openModal({ kind: "disable" });
      return;
    }
    void enableAgent();
  };

  const confirmDisable = async () => {
    if (!onUpdateSettings || busy !== null) {
      return;
    }
    const pendingAtConfirm = current.pending_sign_requests.length;
    setNotice(null);
    setModalError(null);
    setBusy("toggle");
    try {
      const next = await onUpdateSettings(false, current.settings.revision);
      if (next) {
        setLocal(next);
      }
      setModal(null);
      setNotice({
        tone: "info",
        text:
          pendingAtConfirm > 0
            ? t(
                "Built-in SSH Agent disabled; existing keys and trusted hosts are kept, and {count} pending requests can still be resolved or time out.",
                { count: pendingAtConfirm },
              )
            : t(
                "Built-in SSH Agent disabled; existing keys, policies and trusted hosts are kept.",
              ),
      });
    } catch (caught) {
      setModalError(
        describeError(caught, t("Could not update the SSH Agent settings.")),
      );
    } finally {
      setBusy(null);
    }
  };

  const openGenerate = () => {
    if (!onGenerateKey || busy !== null) {
      return;
    }
    setGenerateLabel("");
    setGenerateComment("");
    openModal({ kind: "generate" });
  };

  const submitGenerate = async () => {
    if (!onGenerateKey || busy !== null) {
      return;
    }
    setNotice(null);
    setModalError(null);
    const labelError = validateKeyLabel(generateLabel);
    if (labelError) {
      setModalError(t(policyDraftErrorSource(labelError)));
      return;
    }
    const label = generateLabel.trim();
    setBusy("generate");
    try {
      const next = await onGenerateKey({
        label,
        comment: generateComment.trim(),
      });
      if (next) {
        setLocal(next);
      }
      setGenerateLabel("");
      setGenerateComment("");
      setModal(null);
      setTab("keys");
      setNotice({
        tone: "success",
        text: t(
          "Generated key “{label}”. It asks for approval on every signing request until you change its policy.",
          { label },
        ),
      });
    } catch (caught) {
      setModalError(describeError(caught, t("Could not generate the key.")));
    } finally {
      setBusy(null);
    }
  };

  const openImport = () => {
    if (!onImportKey || busy !== null) {
      return;
    }
    setImportLabel("");
    setImportPrivateKey("");
    setImportPassphrase("");
    openModal({ kind: "import" });
  };

  const submitImport = async () => {
    if (!onImportKey || busy !== null) {
      return;
    }
    setNotice(null);
    setModalError(null);
    const labelError = validateKeyLabel(importLabel);
    if (labelError) {
      setModalError(t(policyDraftErrorSource(labelError)));
      return;
    }
    const privateKeyError = validateImportPrivateKey(
      importPrivateKey,
      importPassphrase,
    );
    if (privateKeyError === "required") {
      setModalError(t("Paste an OpenSSH private key."));
      return;
    }
    if (privateKeyError === "invalid") {
      setModalError(
        t(
          "That is not a complete OpenSSH private key; paste the full BEGIN/END OPENSSH PRIVATE KEY block.",
        ),
      );
      return;
    }
    if (privateKeyError === "passphrase_required") {
      setModalError(t("This private key is encrypted; enter its passphrase."));
      return;
    }
    const label = importLabel.trim();
    setBusy("import");
    try {
      const next = await onImportKey({
        label,
        private_key: importPrivateKey.trim(),
        passphrase: importPassphrase.trim() === "" ? null : importPassphrase,
      });
      if (next) {
        setLocal(next);
      }
      setImportLabel("");
      setImportPrivateKey("");
      setImportPassphrase("");
      setModal(null);
      setTab("keys");
      setNotice({
        tone: "success",
        text: t(
          "Imported key “{label}”. It asks for approval on every signing request until you change its policy.",
          { label },
        ),
      });
    } catch (caught) {
      setModalError(describeError(caught, t("Could not import the key.")));
    } finally {
      setBusy(null);
    }
  };

  const openAddHost = () => {
    if (!onUpsertKnownHost || busy !== null) {
      return;
    }
    setHostLabel("");
    setHostPublicKey("");
    openModal({ kind: "add-host" });
  };

  const submitAddHost = async () => {
    if (!onUpsertKnownHost || busy !== null) {
      return;
    }
    setNotice(null);
    setModalError(null);
    const publicKeyError = validateHostPublicKey(hostPublicKey);
    if (publicKeyError === "required") {
      setModalError(t("Paste a host public key."));
      return;
    }
    if (publicKeyError === "invalid") {
      setModalError(
        t(
          "That host public key is not valid; it must start with ssh-ed25519, ssh-rsa, ecdsa-sha2-nistp256/384/521 or sk-ssh-ed25519@openssh.com followed by a base64 key.",
        ),
      );
      return;
    }
    const trimmedKey = hostPublicKey.trim();
    if (findDuplicateKnownHost(current.known_hosts, trimmedKey)) {
      const duplicate = current.known_hosts.find(
        (host) => host.public_key.trim() === trimmedKey,
      );
      setModalError(
        t("That host public key is already trusted ({name}).", {
          name: duplicate?.host?.trim() ? duplicate.host : t("Untitled host"),
        }),
      );
      return;
    }
    const host = hostLabel.trim();
    setBusy("add-host");
    try {
      const next = await onUpsertKnownHost({
        host,
        public_key: trimmedKey,
      });
      if (next) {
        setLocal(next);
      }
      setHostLabel("");
      setHostPublicKey("");
      setModal(null);
      setTab("hosts");
      setNotice({
        tone: "success",
        text: t(
          "Trusted host “{name}”. Requests from it no longer need first-time confirmation when the key policy allows.",
          { name: host.length > 0 ? host : t("Untitled host") },
        ),
      });
    } catch (caught) {
      setModalError(
        describeError(caught, t("Could not add the trusted host.")),
      );
    } finally {
      setBusy(null);
    }
  };

  const toggleEditKey = (keySummary: SshKeySummary) => {
    if (!onUpdateKey || busy !== null) {
      return;
    }
    if (editingKeyId === keySummary.key_id) {
      setEditingKeyId(null);
      setDraft(null);
      setEditError(null);
      return;
    }
    setNotice(null);
    setModalError(null);
    setEditError(null);
    setEditingKeyId(keySummary.key_id);
    setDraft(policyDraftFromKey(keySummary));
  };

  const savePolicy = async (keyId: string) => {
    if (!draft || !onUpdateKey || busy !== null) {
      return;
    }
    setNotice(null);
    const result = validatePolicyDraft(draft);
    if (!result.ok) {
      setEditError(t(policyDraftErrorSource(result.error)));
      return;
    }
    setEditError(null);
    setBusy("save-policy");
    try {
      const next = await onUpdateKey({
        key_id: keyId,
        label: result.label,
        policy: result.policy,
      });
      if (next) {
        setLocal(next);
      }
      setEditingKeyId(null);
      setDraft(null);
      setNotice({
        tone: "success",
        text: t(
          "Saved the policy for “{label}”. It applies to the next signing request.",
          { label: result.label },
        ),
      });
    } catch (caught) {
      showError(describeError(caught, t("Could not save the key policy.")));
    } finally {
      setBusy(null);
    }
  };

  const requestDeleteKey = (keyId: string) => {
    if (!onDeleteKey || busy !== null) {
      return;
    }
    setEditError(null);
    openModal({ kind: "delete-key", keyId });
  };

  const confirmDeleteKey = async (keyId: string) => {
    if (!onDeleteKey || busy !== null) {
      return;
    }
    const key = current.keys.find((candidate) => candidate.key_id === keyId);
    if (!key) {
      setModal(null);
      return;
    }
    const references = pendingRequestsForKey(
      current.pending_sign_requests,
      keyId,
    );
    if (references.length > 0 && !onRespondSignRequest) {
      setModal(null);
      showError(
        t(
          "Cannot delete this key while pending requests reference it: responding to signing requests is unavailable.",
        ),
      );
      return;
    }
    setNotice(null);
    setModalError(null);
    setBusy("delete-key");
    try {
      for (const request of references) {
        const next = await onRespondSignRequest?.(request.request_id, "deny");
        if (next) {
          setLocal(next);
        }
      }
      const deleted = await onDeleteKey(keyId);
      if (deleted) {
        setLocal(deleted);
      }
      setModal(null);
      if (editingKeyId === keyId) {
        setEditingKeyId(null);
        setDraft(null);
        setEditError(null);
      }
      setNotice({
        tone: "info",
        text:
          references.length === 0
            ? t(
                "Deleted key “{label}”. Sessions using it can no longer sign.",
                { label: key.label },
              )
            : references.length === 1
              ? t(
                  "Deleted key “{label}” and closed 1 pending request that referenced it. Sessions using it can no longer sign.",
                  { label: key.label },
                )
              : t(
                  "Deleted key “{label}” and closed {count} pending requests that referenced it. Sessions using it can no longer sign.",
                  { label: key.label, count: references.length },
                ),
      });
    } catch (caught) {
      setModalError(describeError(caught, t("Could not delete the key.")));
    } finally {
      setBusy(null);
    }
  };

  const confirmForgetHost = async (host: SshKnownHostSummary) => {
    if (!onDeleteKnownHost || busy !== null) {
      return;
    }
    const name = host.host?.trim() ? host.host : t("Untitled host");
    setNotice(null);
    setModalError(null);
    setBusy("forget-host");
    try {
      const next = await onDeleteKnownHost(host.fingerprint);
      if (next) {
        setLocal(next);
      }
      setModal(null);
      setNotice({
        tone: "info",
        text: t(
          "Forgot host “{name}”. Future signing requests from it will require manual confirmation again.",
          { name },
        ),
      });
    } catch (caught) {
      setModalError(describeError(caught, t("Could not forget the host.")));
    } finally {
      setBusy(null);
    }
  };

  const respondRequest = async (
    request: SshSignRequest,
    decision: SshSignDecision,
  ) => {
    if (!onRespondSignRequest || busy !== null) {
      return;
    }
    setNotice(null);
    setBusy(`respond:${request.request_id}`);
    try {
      const next = await onRespondSignRequest(request.request_id, decision);
      if (next) {
        setLocal(next);
      }
      setNotice({
        tone: decision === "deny" ? "info" : "success",
        text:
          decision === "deny"
            ? t(
                "Denied the signing request. The session receives a signing failure.",
              )
            : t(
                "Approved this signing request once. The key policy is unchanged.",
              ),
      });
    } catch (caught) {
      showError(
        describeError(caught, t("Could not answer the SSH signing request.")),
      );
    } finally {
      setBusy(null);
    }
  };

  const confirmAlwaysAllow = async (request: SshSignRequest) => {
    if (!onRespondSignRequest || busy !== null) {
      return;
    }
    const effects = alwaysAllowEffects({ request, state: current });
    const trustedHost = effects.some((effect) => effect.kind === "trust_host");
    setNotice(null);
    setModalError(null);
    setBusy(`respond:${request.request_id}`);
    try {
      const next = await onRespondSignRequest(
        request.request_id,
        "approve_always",
      );
      if (next) {
        setLocal(next);
      }
      setModal(null);
      setNotice({
        tone: "success",
        text: trustedHost
          ? t(
              "Always allowed the request for “{key}”: auto-approve is on and the new host key was added to trusted hosts.",
              { key: request.key_label },
            )
          : t("Always allowed the request for “{key}”: auto-approve is on.", {
              key: request.key_label,
            }),
      });
    } catch (caught) {
      setModalError(
        describeError(caught, t("Could not answer the SSH signing request.")),
      );
    } finally {
      setBusy(null);
    }
  };

  const statusLabel = readOnly
    ? t("Read-only")
    : current.settings.enabled
      ? t("Running")
      : t("Disabled");
  const statusTone = readOnly
    ? "text-warning"
    : current.settings.enabled
      ? "text-success"
      : "text-muted-foreground";
  const statusDescription = current.settings.enabled
    ? t(
        "Sessions request signatures through a Braid-owned socket; private keys are encrypted by the host master key in the system keychain and never leave this host.",
      )
    : t(
        "Disabled: sessions cannot request signatures right now; existing keys and trusted hosts are kept.",
      );

  const earliestRequest =
    pendingCount > 0
      ? [...current.pending_sign_requests].sort(
          (left, right) =>
            pendingRequestDeadline(left) - pendingRequestDeadline(right),
        )[0]
      : undefined;
  const earliestCountdown = earliestRequest
    ? formatCountdown(pendingRequestRemainingMs(earliestRequest, nowMs))
    : "00:00";

  const modalDeleteKey =
    modal?.kind === "delete-key"
      ? current.keys.find((key) => key.key_id === modal.keyId)
      : undefined;
  const modalDeleteReferences = modalDeleteKey
    ? pendingRequestsForKey(
        current.pending_sign_requests,
        modalDeleteKey.key_id,
      )
    : [];
  const modalForgetHost =
    modal?.kind === "forget-host"
      ? current.known_hosts.find(
          (host) => host.fingerprint === modal.fingerprint,
        )
      : undefined;
  const modalAlwaysRequest =
    modal?.kind === "always-allow"
      ? current.pending_sign_requests.find(
          (request) => request.request_id === modal.requestId,
        )
      : undefined;
  const modalAlwaysEffects = modalAlwaysRequest
    ? alwaysAllowEffects({ request: modalAlwaysRequest, state: current })
    : [];

  return (
    <div
      data-testid="ssh-agent-settings"
      className="flex flex-col gap-3.5 text-xs"
    >
      {notice ? (
        <NoticeBanner notice={notice} onDismiss={() => setNotice(null)} />
      ) : null}

      {readOnly ? (
        <div
          data-testid="ssh-agent-readonly-banner"
          className="flex items-start gap-2 rounded-lg border border-warning/30 bg-warning-surface px-3 py-2 text-warning"
        >
          <Lock aria-hidden="true" className="mt-0.5 size-3.5 shrink-0" />
          <div className="min-w-0">
            <p className="text-[11.5px] font-semibold">
              {t("Managed by host policy · Read-only.")}
            </p>
            <p className="mt-0.5 text-[11px] leading-snug">
              {t(
                "This host does not allow SSH Agent settings to be changed here; you can still view keys, trusted hosts and pending requests.",
              )}
            </p>
          </div>
        </div>
      ) : null}

      <section
        data-testid="ssh-agent-status"
        className="flex items-center justify-between gap-4 rounded-card border border-border bg-surface-raised px-4 py-3.5"
      >
        <div className="flex min-w-0 items-start gap-2.5">
          <span
            aria-hidden="true"
            className={cn(
              "mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg",
              current.settings.enabled
                ? "bg-accent/10 text-accent"
                : "bg-surface-muted text-muted-foreground",
            )}
          >
            <KeyRound className="size-4" />
          </span>
          <div className="flex min-w-0 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="text-sm font-semibold text-foreground">
                {t("Built-in SSH agent")}
              </h3>
              <span
                data-testid="ssh-agent-status-label"
                className={cn(
                  "inline-flex items-center gap-1.5 text-[11px] font-medium",
                  statusTone,
                )}
              >
                <span
                  aria-hidden="true"
                  className="size-1.5 rounded-full bg-current"
                />
                {statusLabel}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
              <p className="max-w-xl text-[11px] leading-snug text-muted-foreground">
                {statusDescription}
              </p>
              <button
                type="button"
                onClick={() => openModal({ kind: "info" })}
                className="inline-flex items-center gap-1 text-[11px] font-medium text-accent hover:underline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
              >
                <Shield aria-hidden="true" className="size-3" />
                {t("Security model")}
              </button>
            </div>
          </div>
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={current.settings.enabled}
          aria-label={t("Enable built-in SSH Agent")}
          disabled={busy !== null || !onUpdateSettings}
          onClick={handleSwitch}
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
            current.settings.enabled
              ? "border-accent bg-accent"
              : "border-border-strong bg-surface-muted",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-4 rounded-full shadow-sm transition-transform",
              current.settings.enabled
                ? "translate-x-4 bg-accent-foreground"
                : "translate-x-0.5 bg-muted-foreground",
            )}
          />
        </button>
      </section>

      {pendingCount > 0 && tab !== "pending" ? (
        <div
          data-testid="ssh-agent-pending-banner"
          className="flex flex-wrap items-center gap-2 rounded-[10px] border border-warning/20 bg-warning/5 px-3 py-2 text-[11px] text-foreground"
        >
          <Clock
            aria-hidden="true"
            className="size-3.5 shrink-0 text-warning"
          />
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-0.5">
            <span className="font-semibold">
              {pendingCount === 1
                ? t("1 signing request awaiting approval")
                : t("{count} signing requests awaiting approval", {
                    count: pendingCount,
                  })}
            </span>
            {readOnly ? (
              <span className="text-muted-foreground">
                {t(
                  "Read-only mode: contact the host administrator to handle these requests.",
                )}
              </span>
            ) : (
              <>
                {!current.settings.enabled ? (
                  <span className="text-muted-foreground">
                    {t(
                      "The agent is disabled; pending requests can still be handled or will time out.",
                    )}
                  </span>
                ) : null}
                <span className="text-muted-foreground">
                  {t("Earliest request is denied automatically in {time}.", {
                    time: earliestCountdown,
                  })}
                </span>
              </>
            )}
          </div>
          <Button
            type="button"
            size="sm"
            variant="secondary"
            className="border-warning/30 bg-warning/10 hover:bg-warning/15"
            onClick={() => setTab("pending")}
          >
            {readOnly ? t("View requests") : t("Review & approve")}
          </Button>
        </div>
      ) : null}

      <div className="flex items-end justify-between gap-3 border-b border-border">
        <div
          role="tablist"
          aria-label={t("SSH Agent sections")}
          className="flex items-end gap-5"
        >
          {(
            [
              {
                id: "keys",
                label: "Managed keys",
                icon: KeyRound,
                count: current.keys.length,
                warn: false,
              },
              {
                id: "hosts",
                label: "Trusted hosts",
                icon: Globe,
                count: current.known_hosts.length,
                warn: false,
              },
              {
                id: "pending",
                label: "Pending",
                icon: Clock,
                count: pendingCount,
                warn: true,
              },
            ] as const
          ).map((entry) => {
            const selected = tab === entry.id;
            const Icon = entry.icon;
            return (
              <button
                key={entry.id}
                type="button"
                role="tab"
                aria-selected={selected}
                onClick={() => setTab(entry.id)}
                className={cn(
                  "relative inline-flex h-8 items-center gap-1.5 transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  selected
                    ? "font-semibold text-foreground"
                    : "font-medium text-muted-foreground hover:text-foreground",
                )}
              >
                <Icon
                  aria-hidden="true"
                  className={cn(
                    "size-3.5",
                    selected ? "text-accent" : "opacity-70",
                  )}
                />
                <span>{t(entry.label)}</span>
                <span
                  className={cn(
                    "text-[11px] font-medium tabular-nums",
                    entry.warn && entry.count > 0
                      ? "text-warning"
                      : "text-muted-foreground",
                  )}
                >
                  {entry.count}
                </span>
                {selected ? (
                  <span
                    aria-hidden="true"
                    className="absolute inset-x-0 -bottom-px h-0.5 rounded-t-sm bg-accent"
                  />
                ) : null}
              </button>
            );
          })}
        </div>
        {tab === "keys" && current.keys.length > 0 ? (
          <div className="flex flex-none items-center gap-1 pb-1.5">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null || !onImportKey}
              onClick={openImport}
            >
              <Upload aria-hidden="true" className="size-3.5" />
              {t("Import key")}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onGenerateKey}
              onClick={openGenerate}
            >
              <Plus aria-hidden="true" className="size-3.5" />
              {t("Generate key")}
            </Button>
          </div>
        ) : tab === "hosts" && current.known_hosts.length > 0 ? (
          <div className="flex flex-none items-center gap-1 pb-1.5">
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onUpsertKnownHost}
              onClick={openAddHost}
            >
              <Plus aria-hidden="true" className="size-3.5" />
              {t("Add trusted host")}
            </Button>
          </div>
        ) : null}
      </div>

      {tab === "keys" ? (
        current.keys.length === 0 ? (
          <EmptyState
            icon={KeyRound}
            title={t("No managed keys yet")}
            description={t(
              "Generate an Ed25519 key managed by this host, or import an existing OpenSSH private key. Sessions need the Signing capability to use them.",
            )}
          >
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onGenerateKey}
              onClick={openGenerate}
            >
              <Plus aria-hidden="true" className="size-3.5" />
              {t("Generate key")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="secondary"
              disabled={busy !== null || !onImportKey}
              onClick={openImport}
            >
              <Upload aria-hidden="true" className="size-3.5" />
              {t("Import key")}
            </Button>
          </EmptyState>
        ) : (
          <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-card border border-border bg-surface-raised">
            {current.keys.map((keySummary) => {
              const status = sshKeyStatus(keySummary, nowMs);
              const summary = policySummary(keySummary, nowMs);
              const editing = editingKeyId === keySummary.key_id;
              const expiresAt = keySummary.policy.expires_at ?? null;
              const maxUses = keySummary.policy.max_uses ?? null;
              const usageText =
                maxUses === null
                  ? t("Signed {count} times", { count: keySummary.use_count })
                  : t("Signed {count} / {max} times", {
                      count: keySummary.use_count,
                      max: maxUses,
                    });
              const expiryText =
                expiresAt === null
                  ? t("No expiration")
                  : status === "expired"
                    ? t("Expired {date}", {
                        date: formatDateTime(expiresAt, locale),
                      })
                    : t("Expires {date}", {
                        date: formatDateTime(expiresAt, locale),
                      });
              let summaryContent: ReactNode;
              if (summary.status === "expired") {
                summaryContent = (
                  <span>
                    {t(
                      "Expired · all signing requests have been denied since {date}",
                      { date: formatDateTime(summary.expiresAt, locale) },
                    )}
                  </span>
                );
              } else if (summary.status === "exhausted") {
                summaryContent = (
                  <span>
                    {t(
                      "Use limit reached · signed {count} / {max} times; further requests are denied",
                      { count: summary.useCount, max: summary.maxUses },
                    )}
                  </span>
                );
              } else {
                const lead = summary.autoApprove
                  ? t(
                      "Auto-signed when conditions match and the host is trusted",
                    )
                  : t("Every signing request needs your manual approval");
                const scopeParts: string[] = [
                  summary.allowedHosts.length === 0
                    ? t("Any trusted host")
                    : t("Only hosts {hosts}", {
                        hosts: summary.allowedHosts.join(", "),
                      }),
                ];
                if (summary.allowedRepos.length === 1) {
                  scopeParts.push(
                    t("Repository {name}", {
                      name: repoBasename(summary.allowedRepos[0] ?? ""),
                    }),
                  );
                } else if (summary.allowedRepos.length > 1) {
                  scopeParts.push(
                    t("{count} repositories", {
                      count: summary.allowedRepos.length,
                    }),
                  );
                }
                if (summary.allowedThreadIds.length === 1) {
                  scopeParts.push(
                    t("Session {id}", {
                      id: summary.allowedThreadIds[0] ?? "",
                    }),
                  );
                } else if (summary.allowedThreadIds.length > 1) {
                  scopeParts.push(
                    t("{count} selected sessions", {
                      count: summary.allowedThreadIds.length,
                    }),
                  );
                }
                summaryContent = (
                  <>
                    <span className="font-semibold text-foreground">
                      {lead}
                    </span>
                    <span className="text-muted-foreground">
                      {` · ${scopeParts.join(" · ")}`}
                    </span>
                  </>
                );
              }
              return (
                <li
                  key={keySummary.key_id}
                  data-testid={`ssh-key-${keySummary.key_id}`}
                  className={cn(
                    "flex flex-col px-4 py-3.5",
                    editing && "bg-surface-muted/15",
                  )}
                >
                  <div className="flex items-start gap-2.5">
                    <span
                      aria-hidden="true"
                      className={cn(
                        "mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg",
                        status === "active"
                          ? "bg-accent/10 text-accent"
                          : "bg-surface-muted text-muted-foreground",
                      )}
                    >
                      <KeyRound className="size-4" />
                    </span>
                    <div className="flex min-w-0 flex-1 flex-col gap-1">
                      <div className="flex items-start justify-between gap-3">
                        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                          <span className="text-[13px] font-semibold text-foreground">
                            {keySummary.label}
                          </span>
                          <Badge
                            tone={
                              keySummary.policy.auto_approve
                                ? "info"
                                : "neutral"
                            }
                          >
                            {keySummary.policy.auto_approve
                              ? t("Auto-approve")
                              : t("Ask every time")}
                          </Badge>
                          {status !== "active" ? (
                            <Badge tone="danger">
                              {status === "expired"
                                ? t("Expired")
                                : t("Use limit reached")}
                            </Badge>
                          ) : null}
                        </div>
                        <div className="flex flex-none items-center gap-0.5">
                          <button
                            type="button"
                            aria-label={t("Copy public key")}
                            title={t("Copy full public key")}
                            onClick={() =>
                              void copyText(
                                keySummary.public_key,
                                t("Public key"),
                              )
                            }
                            className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                          >
                            <Copy aria-hidden="true" className="size-3.5" />
                          </button>
                          <Button
                            type="button"
                            size="sm"
                            variant="ghost"
                            className="h-6 px-1.5 text-[11px] text-muted-foreground hover:text-foreground"
                            disabled={busy !== null || !onUpdateKey}
                            onClick={() => toggleEditKey(keySummary)}
                          >
                            {editing ? t("Collapse") : t("Edit policy")}
                          </Button>
                        </div>
                      </div>
                      <div
                        className={cn(
                          "flex items-start gap-1.5 text-[11px] leading-snug",
                          summary.status === "active"
                            ? "text-muted-foreground"
                            : "text-danger",
                        )}
                      >
                        <Shield
                          aria-hidden="true"
                          className="mt-0.5 size-3 shrink-0"
                        />
                        <p className="min-w-0">{summaryContent}</p>
                      </div>
                      <div className="flex flex-wrap items-center gap-1 text-[11px] text-muted-foreground">
                        <span>{keySummary.algorithm}</span>
                        <span aria-hidden="true" className="opacity-40">
                          ·
                        </span>
                        <span>{usageText}</span>
                        <span aria-hidden="true" className="opacity-40">
                          ·
                        </span>
                        <span>{expiryText}</span>
                      </div>
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <button
                          type="button"
                          aria-label={t("Copy fingerprint")}
                          title={t("Copy key fingerprint")}
                          onClick={() =>
                            void copyText(
                              keySummary.fingerprint,
                              t("Fingerprint"),
                            )
                          }
                          className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-0.5 py-0.5 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                        >
                          <Copy
                            aria-hidden="true"
                            className="size-3 shrink-0 opacity-60"
                          />
                          <code className="break-all font-mono text-[11px]">
                            {keySummary.fingerprint}
                          </code>
                        </button>
                        {keySummary.comment ? (
                          <span className="max-w-48 truncate text-[11px] text-muted-foreground/80">
                            {keySummary.comment}
                          </span>
                        ) : null}
                      </div>
                    </div>
                  </div>
                  {editing && draft ? (
                    <PolicyEditor
                      draft={draft}
                      hosts={current.known_hosts}
                      busy={busy !== null}
                      saving={busy === "save-policy"}
                      canUpdate={Boolean(onUpdateKey)}
                      canDelete={Boolean(onDeleteKey)}
                      error={editError}
                      onChange={(next) => {
                        setDraft(next);
                        setEditError(null);
                      }}
                      onSave={() => void savePolicy(keySummary.key_id)}
                      onCancel={() => {
                        setEditingKeyId(null);
                        setDraft(null);
                        setEditError(null);
                      }}
                      onDelete={() => requestDeleteKey(keySummary.key_id)}
                    />
                  ) : null}
                </li>
              );
            })}
          </ul>
        )
      ) : null}

      {tab === "hosts" ? (
        current.known_hosts.length === 0 ? (
          <EmptyState
            icon={Globe}
            title={t("No trusted hosts yet")}
            description={t(
              "Add a host public key you trust and signing requests from it skip first-time confirmation when the key policy allows.",
            )}
          >
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onUpsertKnownHost}
              onClick={openAddHost}
            >
              <Plus aria-hidden="true" className="size-3.5" />
              {t("Add trusted host")}
            </Button>
          </EmptyState>
        ) : (
          <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-card border border-border bg-surface-raised">
            {current.known_hosts.map((host) => {
              const label = host.host?.trim() ? host.host : t("Untitled host");
              return (
                <li
                  key={host.fingerprint}
                  data-testid={`ssh-host-${host.fingerprint}`}
                  className="flex items-start gap-2.5 px-4 py-3"
                >
                  <span
                    aria-hidden="true"
                    className="mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-lg bg-surface-muted text-muted-foreground"
                  >
                    <Globe className="size-4" />
                  </span>
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex items-start justify-between gap-3">
                      <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                        <span className="text-[13px] font-semibold text-foreground">
                          {label}
                        </span>
                        {host.host?.trim() ? null : (
                          <Badge tone="warning">{t("No label")}</Badge>
                        )}
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        className="h-6 flex-none px-1.5 text-[11px] text-muted-foreground hover:bg-danger-surface hover:text-danger"
                        disabled={busy !== null || !onDeleteKnownHost}
                        onClick={() =>
                          openModal({
                            kind: "forget-host",
                            fingerprint: host.fingerprint,
                          })
                        }
                      >
                        {t("Forget")}
                      </Button>
                    </div>
                    <div className="flex flex-wrap items-center gap-1 text-[11px] text-muted-foreground">
                      <span>{host.algorithm}</span>
                      <span aria-hidden="true" className="opacity-40">
                        ·
                      </span>
                      <span>
                        {t("Added {date}", {
                          date: formatDate(host.created_at, locale),
                        })}
                      </span>
                      {host.updated_at > host.created_at ? (
                        <>
                          <span aria-hidden="true" className="opacity-40">
                            ·
                          </span>
                          <span>
                            {t("Updated {date}", {
                              date: formatDate(host.updated_at, locale),
                            })}
                          </span>
                        </>
                      ) : null}
                    </div>
                    <button
                      type="button"
                      aria-label={t("Copy host fingerprint")}
                      title={t("Copy host fingerprint")}
                      onClick={() =>
                        void copyText(host.fingerprint, t("Host fingerprint"))
                      }
                      className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-0.5 py-0.5 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                    >
                      <Copy
                        aria-hidden="true"
                        className="size-3 shrink-0 opacity-60"
                      />
                      <code className="break-all font-mono text-[11px]">
                        {host.fingerprint}
                      </code>
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )
      ) : null}

      {tab === "pending" ? (
        pendingCount === 0 ? (
          <EmptyState
            icon={ShieldCheck}
            title={t("No pending signing requests")}
            description={t(
              "Requests that need your decision appear here and in the app-wide approval dialog. Unanswered requests are denied automatically after 120 seconds.",
            )}
          />
        ) : (
          <ul className="flex flex-col gap-2">
            {current.pending_sign_requests.map((request) => {
              const unknown = isUnknownHostRequest(request);
              const key = current.keys.find(
                (candidate) => candidate.key_id === request.key_id,
              );
              const countdown = formatCountdown(
                pendingRequestRemainingMs(request, nowMs),
              );
              const locked = busy !== null || !onRespondSignRequest;
              const note = unknown
                ? t(
                    "“Always allow” trusts this host key and turns on auto-approve for the key; you will review the exact changes before confirming.",
                  )
                : key &&
                    request.host_label &&
                    key.policy.allowed_hosts.length > 0 &&
                    !key.policy.allowed_hosts.includes(request.host_label)
                  ? t(
                      "“Always allow” turns on auto-approve for the key and adds the current host to its allowed hosts; you will review the exact changes before confirming.",
                    )
                  : t(
                      "“Always allow” turns on auto-approve for the key; you will review the exact changes before confirming.",
                    );
              return (
                <li
                  key={request.request_id}
                  data-testid={`ssh-sign-request-${request.request_id}`}
                  className="flex flex-col gap-3 rounded-card border border-warning/25 bg-surface-raised p-4"
                >
                  <div className="flex items-start justify-between gap-3">
                    <div className="flex min-w-0 items-start gap-2.5">
                      <span
                        aria-hidden="true"
                        className={cn(
                          "flex size-8 shrink-0 items-center justify-center rounded-lg",
                          unknown
                            ? "bg-warning/15 text-warning"
                            : "bg-accent/10 text-accent",
                        )}
                      >
                        {unknown ? (
                          <Globe className="size-4" />
                        ) : (
                          <KeyRound className="size-4" />
                        )}
                      </span>
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-[13px] font-semibold text-foreground">
                            {request.key_label}
                          </span>
                          <Badge tone={unknown ? "warning" : "info"}>
                            {unknown
                              ? t("Unknown host key")
                              : t("Policy requires approval")}
                          </Badge>
                        </div>
                        <span className="mt-0.5 block text-[11px] text-muted-foreground">
                          {t(
                            "Session {thread} is requesting a signature with this key.",
                            { thread: request.thread_id },
                          )}
                        </span>
                      </div>
                    </div>
                    <span className="flex flex-none items-center gap-1 whitespace-nowrap text-[11px] text-warning">
                      <Clock aria-hidden="true" className="size-3" />
                      {t("Denies automatically in {time}", {
                        time: countdown,
                      })}
                    </span>
                  </div>

                  <div className="grid gap-x-6 gap-y-3 border-y border-border py-3 sm:grid-cols-2">
                    <div className="flex min-w-0 flex-col gap-1">
                      <span className="text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                        {t("Signing key")}
                      </span>
                      <span className="text-[11.5px] font-medium text-foreground">
                        {request.key_label}
                        <span className="font-normal text-muted-foreground">
                          {` · ${request.algorithm}`}
                        </span>
                      </span>
                      <button
                        type="button"
                        aria-label={t("Copy fingerprint")}
                        title={t("Copy key fingerprint")}
                        onClick={() =>
                          void copyText(request.fingerprint, t("Fingerprint"))
                        }
                        className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-0.5 py-0.5 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                      >
                        <Copy
                          aria-hidden="true"
                          className="size-3 shrink-0 opacity-60"
                        />
                        <code className="break-all font-mono text-[10.5px]">
                          {request.fingerprint}
                        </code>
                      </button>
                    </div>
                    <div className="flex min-w-0 flex-col gap-1">
                      <span className="text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                        {t("Session & repository")}
                      </span>
                      <span className="text-[11.5px] text-foreground">
                        {t("Session {thread}", { thread: request.thread_id })}
                      </span>
                      <code className="break-all font-mono text-[10.5px] text-muted-foreground">
                        {request.repo_path?.trim()
                          ? request.repo_path
                          : t("No repository linked")}
                      </code>
                    </div>
                    <div className="flex min-w-0 flex-col gap-1">
                      <span
                        className={cn(
                          "text-[10px] font-semibold tracking-wide uppercase",
                          unknown ? "text-warning" : "text-muted-foreground",
                        )}
                      >
                        {unknown
                          ? t("Unknown host key (not yet trusted)")
                          : t("Target host")}
                      </span>
                      {unknown ? (
                        <>
                          {request.host_fingerprint ? (
                            <button
                              type="button"
                              aria-label={t("Copy host fingerprint")}
                              title={t("Copy host fingerprint")}
                              onClick={() =>
                                void copyText(
                                  request.host_fingerprint ?? "",
                                  t("Host fingerprint"),
                                )
                              }
                              className="inline-flex min-w-0 items-center gap-1.5 rounded-md px-0.5 py-0.5 text-muted-foreground hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                            >
                              <Copy
                                aria-hidden="true"
                                className="size-3 shrink-0 opacity-60"
                              />
                              <code className="break-all font-mono text-[10.5px]">
                                {request.host_fingerprint}
                              </code>
                            </button>
                          ) : (
                            <span className="text-[11px] text-muted-foreground">
                              {t("Unknown fingerprint")}
                            </span>
                          )}
                          <span className="text-[10.5px] leading-snug text-muted-foreground">
                            {t(
                              "Verify the fingerprint matches the destination host before approving or trusting it.",
                            )}
                          </span>
                        </>
                      ) : (
                        <>
                          <span className="text-[11.5px] text-foreground">
                            {request.host_label?.trim()
                              ? request.host_label
                              : t("Untitled host")}
                          </span>
                          <code className="break-all font-mono text-[10.5px] text-muted-foreground">
                            {request.host_fingerprint ?? t("No host binding")}
                          </code>
                        </>
                      )}
                    </div>
                    <div className="flex min-w-0 flex-col gap-1">
                      <span className="text-[10px] font-semibold tracking-wide text-muted-foreground uppercase">
                        {t("Data digest (SHA-256)")}
                      </span>
                      <code className="break-all font-mono text-[10.5px] text-muted-foreground">
                        {request.data_sha256}
                      </code>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <p className="max-w-md text-[11px] leading-snug text-muted-foreground">
                      {note}
                    </p>
                    <div className="ml-auto flex flex-none items-center gap-1.5">
                      {readOnly ? (
                        <span className="text-[11px] text-muted-foreground">
                          {t("Read-only mode")}
                        </span>
                      ) : null}
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={locked}
                        onClick={() => void respondRequest(request, "deny")}
                      >
                        {t("Deny")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        disabled={locked}
                        onClick={() =>
                          void respondRequest(request, "approve_once")
                        }
                      >
                        {t("Approve once")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        variant="secondary"
                        disabled={locked}
                        onClick={() =>
                          openModal({
                            kind: "always-allow",
                            requestId: request.request_id,
                          })
                        }
                      >
                        {t("Always allow")}
                      </Button>
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        )
      ) : null}

      {modal?.kind === "generate" ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Generate managed key")}
          description={t(
            "The private key stays on this host, encrypted by the master key in the system keychain.",
          )}
          className="w-[min(30rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote>
            {t(
              "The algorithm is fixed to Ed25519. New keys use Ask every time until you change their policy.",
            )}
          </ModalNote>
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("Display name")}
            </span>
            <Input
              aria-label={t("Display name")}
              value={generateLabel}
              maxLength={80}
              placeholder={t("e.g. GitHub · Work")}
              disabled={busy !== null}
              onChange={(event) => setGenerateLabel(event.target.value)}
            />
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("Comment (optional)")}
            </span>
            <Input
              aria-label={t("Comment (optional)")}
              value={generateComment}
              placeholder={t("e.g. yuqiyu@MacBook-Pro")}
              disabled={busy !== null}
              onChange={(event) => setGenerateComment(event.target.value)}
            />
          </div>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onGenerateKey}
              onClick={() => void submitGenerate()}
            >
              {busy === "generate" ? t("Generating…") : t("Generate key")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "import" ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Import OpenSSH private key")}
          description={t(
            "The private key is re-encrypted with the host master key before it is stored.",
          )}
          className="w-[min(30rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("Display name")}
            </span>
            <Input
              aria-label={t("Display name")}
              value={importLabel}
              maxLength={80}
              placeholder={t("e.g. Imported · Work")}
              disabled={busy !== null}
              onChange={(event) => setImportLabel(event.target.value)}
            />
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("OpenSSH private key")}
            </span>
            <textarea
              aria-label={t("OpenSSH private key")}
              value={importPrivateKey}
              rows={5}
              placeholder={t("-----BEGIN OPENSSH PRIVATE KEY-----")}
              disabled={busy !== null}
              onChange={(event) => setImportPrivateKey(event.target.value)}
              className="min-h-24 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 font-mono text-[11px] text-foreground placeholder:text-muted-foreground/60 hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
            />
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("Passphrase (optional)")}
            </span>
            <Input
              aria-label={t("Passphrase (optional)")}
              type="password"
              autoComplete="off"
              value={importPassphrase}
              placeholder={t("Used only to decrypt this import")}
              disabled={busy !== null}
              onChange={(event) => setImportPassphrase(event.target.value)}
            />
          </div>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <p className="text-[11px] leading-snug text-muted-foreground">
            {t(
              "The passphrase is only used to decrypt the key for this import.",
            )}
          </p>
          <p className="text-[11px] leading-snug text-muted-foreground">
            {t(
              "Imported keys use Ask every time until you change the policy. Only unencrypted or passphrase-protected OpenSSH private keys are accepted.",
            )}
          </p>
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onImportKey}
              onClick={() => void submitImport()}
            >
              {busy === "import" ? t("Importing…") : t("Import key")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "add-host" ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Add trusted host key")}
          description={t(
            "Host labels are optional; unlabeled hosts appear as Untitled host.",
          )}
          className="w-[min(30rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote>
            {t(
              "Once trusted, signing requests from this host key skip first-time confirmation when the key policy allows; verify the fingerprint through a trusted channel first.",
            )}
          </ModalNote>
          <div className="flex flex-col gap-1">
            <span className="flex flex-wrap items-center gap-1 text-[11px] font-medium text-foreground">
              {t("Host label")}
              <em className="text-[10px] font-normal text-muted-foreground not-italic">
                {t("Optional")}
              </em>
            </span>
            <Input
              aria-label={t("Host label")}
              value={hostLabel}
              maxLength={255}
              placeholder={t("e.g. github.com")}
              disabled={busy !== null}
              onChange={(event) => setHostLabel(event.target.value)}
            />
          </div>
          <div className="flex flex-col gap-1">
            <span className="text-[11px] font-medium text-foreground">
              {t("Host public key")}
            </span>
            <textarea
              aria-label={t("Host public key")}
              value={hostPublicKey}
              rows={4}
              placeholder={t("ssh-ed25519 AAAA...")}
              disabled={busy !== null}
              onChange={(event) => setHostPublicKey(event.target.value)}
              className="min-h-20 w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 font-mono text-[11px] text-foreground placeholder:text-muted-foreground/60 hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
            />
          </div>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onUpsertKnownHost}
              onClick={() => void submitAddHost()}
            >
              {busy === "add-host" ? t("Adding…") : t("Add trusted host")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "info" ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Security model and how it works")}
          description={t(
            "How the built-in SSH Agent protects managed keys and signing requests",
          )}
          className="w-[min(30rem,92vw)]"
          bodyClassName="flex max-h-[60vh] flex-col gap-3 overflow-y-auto"
        >
          <ol className="flex flex-col gap-2">
            {SECURITY_STEPS.map((step, index) => (
              <li
                key={step.title}
                className="flex gap-2.5 rounded-lg border border-border bg-surface-muted/40 p-2.5"
              >
                <span
                  aria-hidden="true"
                  className="flex size-5 shrink-0 items-center justify-center rounded-full bg-accent/15 text-[10px] font-bold text-accent"
                >
                  {index + 1}
                </span>
                <div className="min-w-0">
                  <b className="block text-[11.5px] font-semibold text-foreground">
                    {t(step.title)}
                  </b>
                  <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                    {t(step.description)}
                  </span>
                </div>
              </li>
            ))}
          </ol>
          <div className="flex justify-end">
            <Button type="button" size="sm" onClick={closeModal}>
              {t("Got it")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "disable" ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Disable built-in SSH Agent?")}
          className="w-[min(26rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote tone="warn">
            {pendingCount > 0
              ? t(
                  "After disabling, new sessions cannot list keys or start new signing requests. {count} pending signing requests are kept and can still be resolved or will time out; disabling does not deny them.",
                  { count: pendingCount },
                )
              : t(
                  "After disabling, new sessions cannot list keys or start new signing requests. Existing keys, policies and trusted hosts are kept and restored when re-enabled.",
                )}
          </ModalNote>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="danger"
              disabled={busy !== null || !onUpdateSettings}
              onClick={() => void confirmDisable()}
            >
              {busy === "toggle" ? t("Disabling…") : t("Disable agent")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "delete-key" && modalDeleteKey ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Delete key?")}
          className="w-[min(26rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote tone="danger">
            {t(
              "Deleting permanently removes key “{label}” and its private key. Sessions using it lose signing immediately (signed {times} times); this cannot be undone.",
              {
                label: modalDeleteKey.label,
                times: modalDeleteKey.use_count,
              },
            )}
          </ModalNote>
          {modalDeleteReferences.length > 0 ? (
            <p className="text-[11px] leading-snug text-muted-foreground">
              {modalDeleteReferences.length === 1
                ? t(
                    "1 pending signing request referencing it will be denied and closed.",
                  )
                : t(
                    "{count} pending signing requests referencing it will be denied and closed.",
                    { count: modalDeleteReferences.length },
                  )}
            </p>
          ) : null}
          <code className="break-all rounded-md bg-surface-muted/60 px-2 py-1 font-mono text-[11px] text-muted-foreground">
            {modalDeleteKey.fingerprint}
          </code>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="danger"
              disabled={busy !== null || !onDeleteKey}
              onClick={() => void confirmDeleteKey(modalDeleteKey.key_id)}
            >
              {busy === "delete-key" ? t("Deleting…") : t("Delete key")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "forget-host" && modalForgetHost ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Forget this host key?")}
          className="w-[min(26rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote tone="danger">
            {t(
              "After forgetting {name}, signing requests from this host key will require manual confirmation again until you trust it again.",
              {
                name: modalForgetHost.host?.trim()
                  ? modalForgetHost.host
                  : t("Untitled host"),
              },
            )}
          </ModalNote>
          <code className="break-all rounded-md bg-surface-muted/60 px-2 py-1 font-mono text-[11px] text-muted-foreground">
            {modalForgetHost.fingerprint}
          </code>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="danger"
              disabled={busy !== null || !onDeleteKnownHost}
              onClick={() => void confirmForgetHost(modalForgetHost)}
            >
              {busy === "forget-host" ? t("Forgetting…") : t("Forget host")}
            </Button>
          </div>
        </Dialog>
      ) : null}

      {modal?.kind === "always-allow" && modalAlwaysRequest ? (
        <Dialog
          open
          onOpenChange={(next) => {
            if (!next) {
              closeModal();
            }
          }}
          title={t("Always allow this signing request?")}
          className="w-[min(30rem,92vw)]"
          bodyClassName="flex flex-col gap-3"
        >
          <ModalNote tone="warn">
            {t(
              "Answer the signing request from session {thread} for key {key} and make these changes:",
              {
                thread: modalAlwaysRequest.thread_id,
                key: modalAlwaysRequest.key_label,
              },
            )}
          </ModalNote>
          <ul className="flex flex-col gap-1.5">
            {modalAlwaysEffects.map((effect, index) => (
              <li
                key={`${effect.kind}-${index}`}
                className="flex items-start gap-2 text-[11.5px] leading-snug text-foreground"
              >
                <Check
                  aria-hidden="true"
                  className="mt-0.5 size-3.5 shrink-0 text-warning"
                />
                <span>{alwaysAllowEffectText(effect, t)}</span>
              </li>
            ))}
          </ul>
          <p className="text-[11px] leading-snug text-muted-foreground">
            {t(
              "This signature is allowed immediately; the policy and trusted-host changes are saved and can be changed or forgotten later.",
            )}
          </p>
          {modalError ? (
            <p role="alert" className="text-[11px] text-danger">
              {modalError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2 pt-1">
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={busy !== null}
              onClick={closeModal}
            >
              {t("Cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={busy !== null || !onRespondSignRequest}
              onClick={() => void confirmAlwaysAllow(modalAlwaysRequest)}
            >
              {busy === `respond:${modalAlwaysRequest.request_id}`
                ? t("Working…")
                : t("Confirm always allow")}
            </Button>
          </div>
        </Dialog>
      ) : null}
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
        <p role="alert" className="text-xs text-danger">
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
