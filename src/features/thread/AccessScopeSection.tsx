import type {
  AccessScopeDefaultGrant,
  HostAccessScopeDefaults,
  PathAccessMode,
  SessionAccessScope,
  SessionCapability,
  SessionIsolationMode,
  SessionPathGrant,
} from "@braid/protocol-ts";
import {
  Bot,
  Cloud,
  Container,
  Database,
  FileText,
  Folder,
  GitBranch,
  Globe,
  KeyRound,
  Loader2,
  Lock,
  type LucideIcon,
  Monitor,
  Package,
  Shield,
  Terminal,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { shortenHome } from "./authorized-paths";
import {
  normalizeSessionCapabilities,
  SESSION_CAPABILITIES,
  scopeSessionCapabilities,
} from "./sessionCapabilities";

export type SetAccessScopeDefaultInput = {
  grants: AccessScopeDefaultGrant[];
  capabilities: SessionCapability[];
  expectedRevision: number;
};

export type SetAccessScopeDefaultResult = {
  ok: boolean;
  error?: string;
  conflict?: boolean;
} | void;

export type AccessScopeSectionProps = {
  /** Effective isolation scope of the selected thread; absent hides the section. */
  scope?: SessionAccessScope | null;
  onUpdatePathGrantMode?: (
    grantId: string,
    accessMode: PathAccessMode,
  ) => void | Promise<unknown>;
  onRevokePathGrant?: (grantId: string) => void | Promise<unknown>;
  onSetCapability?: (
    capability: SessionCapability,
    enabled: boolean,
  ) => void | Promise<unknown>;
  onSetSshAgentAccess?: (enabled: boolean) => void | Promise<unknown>;
  onSetIsolationMode?: (mode: SessionIsolationMode) => void | Promise<unknown>;
  /** Opens the composer's authorized-paths modal for quick multi-select. */
  onOpenAuthorizedPaths?: () => void;
  /** Host defaults for new sessions; absent renders session-only controls. */
  hostDefaults?: HostAccessScopeDefaults | null;
  /** Saves this session's paths and capabilities as the host defaults. */
  onSetAsDefault?: (
    input: SetAccessScopeDefaultInput,
  ) => SetAccessScopeDefaultResult | Promise<SetAccessScopeDefaultResult>;
  /** Restores this session to the current host defaults. */
  onResetToDefaults?: () => void | Promise<unknown>;
  /** Disables defaults actions while another save is in flight. */
  defaultsBusy?: boolean;
};

type ScopeTab = "paths" | "capabilities";

type DefaultMessage = {
  kind: "success" | "error" | "conflict";
  text: string;
};

const CAPABILITY_ICONS: Record<string, LucideIcon> = {
  signing: KeyRound,
  terminal: Terminal,
  docker: Container,
  browser: Globe,
  git: GitBranch,
  dev_tools: Database,
  desktop: Monitor,
  automation: Bot,
  cloud: Cloud,
  global_install: Package,
};

/** Converts host default grants into session-shaped draft path grants. */
export function defaultGrantsToSessionGrants(
  defaults: HostAccessScopeDefaults | null | undefined,
): SessionPathGrant[] {
  return (defaults?.grants ?? []).map((grant) => ({
    grant_id: grant.canonical_path,
    canonical_path: grant.canonical_path,
    is_directory: grant.is_directory,
    access_mode: grant.access_mode,
    scope: "session",
    source: "host_default",
    source_turn_id: null,
    policy_epoch: 0,
    created_at: 0,
    updated_at: 0,
  }));
}

/**
 * Whether a session's paths and capabilities match the host defaults as sets,
 * ignoring order. Isolation mode is excluded because defaults never persist
 * the unrestricted override.
 */
export function defaultsEqualScope(
  scope: SessionAccessScope | null | undefined,
  defaults: HostAccessScopeDefaults | null | undefined,
): boolean {
  if (!scope || !defaults) {
    return false;
  }
  const scopeGrants = scope.grants ?? [];
  if (scopeGrants.length !== defaults.grants.length) {
    return false;
  }
  const grantKey = (grant: {
    canonical_path: string;
    access_mode: PathAccessMode;
  }) => `${grant.canonical_path}\u0000${grant.access_mode}`;
  const scopeGrantKeys = new Set(scopeGrants.map(grantKey));
  if (!defaults.grants.every((grant) => scopeGrantKeys.has(grantKey(grant)))) {
    return false;
  }
  const capabilities = new Set(scopeSessionCapabilities(scope));
  const defaultCapabilities = new Set(
    normalizeSessionCapabilities(defaults.capabilities),
  );
  if (capabilities.size !== defaultCapabilities.size) {
    return false;
  }
  for (const capability of defaultCapabilities) {
    if (!capabilities.has(capability)) {
      return false;
    }
  }
  return true;
}

/**
 * Session Access Scope popover content: the inherent workspace, tabbed
 * authorized paths and capabilities, the isolation escape hatch menu and the
 * footer that saves or resets host defaults.
 */
export function AccessScopeSection({
  scope,
  onUpdatePathGrantMode,
  onRevokePathGrant,
  onSetCapability,
  onSetSshAgentAccess,
  onSetIsolationMode,
  onOpenAuthorizedPaths,
  hostDefaults: hostDefaultsProp,
  onSetAsDefault,
  onResetToDefaults,
  defaultsBusy = false,
}: AccessScopeSectionProps) {
  const t = useT();
  const [tab, setTab] = useState<ScopeTab>("paths");
  const [menuOpen, setMenuOpen] = useState(false);
  const [confirmingUnrestricted, setConfirmingUnrestricted] = useState(false);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<DefaultMessage | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuOpen) {
      return;
    }
    const dismissOutside = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && menuRef.current?.contains(target)) {
        return;
      }
      setMenuOpen(false);
    };
    document.addEventListener("mousedown", dismissOutside);
    return () => document.removeEventListener("mousedown", dismissOutside);
  }, [menuOpen]);

  if (!scope) {
    return null;
  }
  const hostDefaults = hostDefaultsProp ?? null;
  const grants = scope.grants;
  const capabilities = scopeSessionCapabilities(scope);
  const unrestricted = scope.isolation_mode === "unrestricted_override";
  const locked = hostDefaults?.locked === true;
  const differs = hostDefaults
    ? !defaultsEqualScope(scope, hostDefaults)
    : false;
  const busy = saving || defaultsBusy;

  const statusLabel = locked
    ? t("Defaults locked")
    : hostDefaults
      ? differs
        ? t("Customized")
        : t("Inherited from defaults")
      : t("This session only");

  const toggleCapability = (capability: SessionCapability, enabled: boolean) =>
    capability === "signing" && onSetSshAgentAccess
      ? onSetSshAgentAccess(enabled)
      : onSetCapability?.(capability, enabled);

  const selectTab = (next: ScopeTab) => {
    setTab(next);
    setMenuOpen(false);
  };

  const closeMenu = () => {
    setConfirmingUnrestricted(false);
    setMenuOpen(false);
  };

  const setAsDefaultDisabled = !hostDefaults || locked || busy || !differs;
  const setAsDefaultTitle = locked
    ? t("Defaults are locked by host policy")
    : !hostDefaults
      ? t("Host defaults unavailable")
      : defaultsBusy
        ? t("Saving…")
        : saving
          ? t("Saving…")
          : !differs
            ? t("Session already matches host defaults")
            : t(
                "Save this session's paths and capabilities as the host defaults for new sessions.",
              );

  const handleSetAsDefault = async () => {
    if (!onSetAsDefault || !hostDefaults || locked || busy || !differs) {
      return;
    }
    setSaving(true);
    setMessage(null);
    try {
      const result = await onSetAsDefault({
        grants: scope.grants.map((grant) => ({
          canonical_path: grant.canonical_path,
          is_directory: grant.is_directory,
          access_mode: grant.access_mode,
        })),
        capabilities: scopeSessionCapabilities(scope),
        expectedRevision: hostDefaults.revision,
      });
      if (result && typeof result === "object" && result.ok === false) {
        if (result.conflict) {
          setMessage({
            kind: "conflict",
            text: t(
              "Defaults changed in another session — refreshed latest defaults; review and try again.",
            ),
          });
        } else {
          setMessage({
            kind: "error",
            text: result.error || t("Save failed"),
          });
        }
        return;
      }
      setMessage({ kind: "success", text: t("Saved as default") });
    } catch (error) {
      setMessage({
        kind: "error",
        text:
          error instanceof Error && error.message
            ? error.message
            : t("Save failed"),
      });
    } finally {
      setSaving(false);
    }
  };

  const handleReset = () => {
    if (!onResetToDefaults || busy) {
      return;
    }
    setMessage(null);
    void Promise.resolve(onResetToDefaults()).catch(() => undefined);
  };

  return (
    <div data-testid="access-scope-section" className="flex flex-col">
      <div className="flex min-w-0 items-center gap-1.5 px-3 pt-2.5 pb-2">
        <Shield
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="shrink-0 text-xs font-semibold text-foreground">
          {t("Access Scope")}
        </span>
        <span
          data-testid="access-scope-source-status"
          className={cn(
            "min-w-0 truncate rounded-full border px-1.5 py-0 text-[10px] font-medium",
            locked
              ? "border-border bg-surface text-muted-foreground"
              : differs
                ? "border-warning/30 bg-warning-surface text-warning"
                : "border-success/30 bg-success-surface text-success",
          )}
        >
          {statusLabel}
        </span>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          {onOpenAuthorizedPaths ? (
            <button
              type="button"
              onClick={onOpenAuthorizedPaths}
              className="cursor-pointer text-[11px] font-medium text-accent hover:underline"
            >
              {t("Manage")}
            </button>
          ) : null}
          {onSetIsolationMode ? (
            <div className="relative" ref={menuRef}>
              <button
                type="button"
                data-testid="access-scope-overflow-button"
                aria-label={t("More actions")}
                title={t("More actions")}
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                onClick={() => {
                  setConfirmingUnrestricted(false);
                  setMenuOpen((open) => !open);
                }}
                className="inline-flex size-5 cursor-pointer items-center justify-center rounded text-xs leading-none text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
              >
                ⋯
              </button>
              {menuOpen ? (
                <div
                  role="menu"
                  aria-label={t("More actions")}
                  data-testid="access-scope-overflow-menu"
                  className="absolute top-full right-0 z-40 mt-1 flex w-56 flex-col gap-0.5 rounded-md border border-border-strong bg-surface-raised p-1 shadow-2xl"
                >
                  {unrestricted ? (
                    <button
                      type="button"
                      onClick={() => {
                        closeMenu();
                        void onSetIsolationMode("strict");
                      }}
                      className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
                    >
                      <span>{t("Restore workspace isolation")}</span>
                      <span className="text-[10px] font-semibold text-danger">
                        {t("Off")}
                      </span>
                    </button>
                  ) : confirmingUnrestricted ? (
                    <>
                      <button
                        type="button"
                        onClick={() => {
                          closeMenu();
                          void onSetIsolationMode("unrestricted_override");
                        }}
                        className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
                      >
                        <span>{t("Confirm disable isolation")}</span>
                        <span className="text-[10px] text-warning">
                          {t("Confirm")}
                        </span>
                      </button>
                      <button
                        type="button"
                        onClick={() => setConfirmingUnrestricted(false)}
                        className="flex w-full cursor-pointer items-center justify-center rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
                      >
                        {t("Cancel")}
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setConfirmingUnrestricted(true)}
                      className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
                    >
                      <span>{t("Disable isolation (escape hatch)")}</span>
                      <span className="text-[10px] text-muted-foreground">
                        {t("Protected")}
                      </span>
                    </button>
                  )}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>

      <div className="mx-3 flex flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2">
        <div className="flex items-center justify-between gap-1 text-xs">
          <span className="truncate font-medium text-foreground">
            {t("Current session workspace")}
          </span>
          <Badge
            tone={unrestricted ? "danger" : "neutral"}
            className="shrink-0 px-1.5 py-0 font-mono text-[10px]"
          >
            {unrestricted ? t("Unrestricted") : t("RW · inherent")}
          </Badge>
        </div>
        <p className="text-[11px] text-muted-foreground">
          {unrestricted
            ? t(
                "Full host filesystem access, including $HOME and other sessions.",
              )
            : t("Other sessions, $HOME and ~/.braid core state are blocked.")}
        </p>
      </div>

      <div
        role="tablist"
        className="mx-3 mt-2 grid grid-cols-2 gap-1 rounded-lg border border-border bg-surface p-0.5"
      >
        <button
          type="button"
          role="tab"
          aria-selected={tab === "paths"}
          data-testid="access-scope-tab-paths"
          onClick={() => selectTab("paths")}
          className={cn(
            "h-6 cursor-pointer truncate rounded-md px-1.5 text-[11px] font-medium transition-colors",
            tab === "paths"
              ? "bg-surface-raised text-foreground shadow-sm"
              : "text-muted-foreground hover:text-foreground",
          )}
        >
          {t("Authorized Paths ({count})", { count: grants.length })}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={tab === "capabilities"}
          data-testid="access-scope-tab-capabilities"
          onClick={() => selectTab("capabilities")}
          className={cn(
            "h-6 cursor-pointer truncate rounded-md px-1.5 text-[11px] font-medium transition-colors",
            tab === "capabilities"
              ? "bg-surface-raised text-foreground shadow-sm"
              : "text-muted-foreground hover:text-foreground",
          )}
        >
          {t("Session Capabilities ({count}/{total})", {
            count: capabilities.length,
            total: SESSION_CAPABILITIES.length,
          })}
        </button>
      </div>

      <div
        role="tabpanel"
        data-testid="access-scope-tab-body"
        className="mx-3 mt-2 h-40 overflow-y-auto"
      >
        {tab === "paths" ? (
          grants.length === 0 ? (
            <div className="flex flex-col items-center gap-2 rounded-lg border border-dashed border-border px-2.5 py-3 text-center text-[11px] text-muted-foreground">
              <Folder
                aria-hidden="true"
                className="size-4 text-muted-foreground"
              />
              <span>{t("Restricted to this session workspace only.")}</span>
              {onOpenAuthorizedPaths ? (
                <button
                  type="button"
                  onClick={onOpenAuthorizedPaths}
                  className="h-7 w-full cursor-pointer rounded-md border border-border text-[11px] font-medium text-foreground hover:bg-surface-muted"
                >
                  {t("+ Add paths")}
                </button>
              ) : null}
            </div>
          ) : (
            <div className="flex flex-col gap-1.5">
              <ul className="flex flex-col gap-1.5">
                {grants.map((grant) => {
                  const readWrite = grant.access_mode === "read_write";
                  return (
                    <li
                      key={grant.grant_id}
                      data-testid="access-scope-path-row"
                      className="flex items-center gap-2 rounded-md border border-border bg-surface px-2 py-1.5"
                    >
                      <span
                        aria-hidden="true"
                        className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-surface text-muted-foreground"
                      >
                        {grant.is_directory ? (
                          <Folder className="size-3.5" />
                        ) : (
                          <FileText className="size-3.5" />
                        )}
                      </span>
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span
                          dir="rtl"
                          title={grant.canonical_path}
                          style={{ direction: "rtl", textAlign: "left" }}
                          className="path-tail min-w-0 truncate font-mono text-[11px] text-foreground"
                        >
                          <bdi dir="ltr">
                            {shortenHome(grant.canonical_path)}
                          </bdi>
                        </span>
                        <span className="truncate text-[10px] text-muted-foreground">
                          {grant.is_directory ? t("Directory") : t("File")} ·{" "}
                          {grant.source.replace(/_/gu, " ")}
                        </span>
                      </span>
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          aria-label={t("Toggle access mode for {path}", {
                            path: grant.canonical_path,
                          })}
                          title={t("Switch RO / RW")}
                          onClick={() =>
                            void onUpdatePathGrantMode?.(
                              grant.grant_id,
                              readWrite ? "read_only" : "read_write",
                            )
                          }
                          className={cn(
                            "rounded px-1.5 py-0 font-mono text-[10px] font-medium",
                            readWrite
                              ? "border border-warning/30 bg-warning-surface text-warning"
                              : "border border-accent/30 bg-accent/15 text-accent",
                          )}
                        >
                          {readWrite ? t("RW") : t("RO")}
                        </button>
                        <button
                          type="button"
                          aria-label={t("Revoke {path}", {
                            path: grant.canonical_path,
                          })}
                          title={t("Revoke access")}
                          onClick={() =>
                            void onRevokePathGrant?.(grant.grant_id)
                          }
                          className="inline-flex size-4 items-center justify-center rounded text-[11px] text-muted-foreground hover:text-danger"
                        >
                          ×
                        </button>
                      </div>
                    </li>
                  );
                })}
              </ul>
              {onOpenAuthorizedPaths ? (
                <button
                  type="button"
                  onClick={onOpenAuthorizedPaths}
                  className="h-7 w-full shrink-0 cursor-pointer rounded-md border border-border text-[11px] font-medium text-foreground hover:bg-surface-muted"
                >
                  {t("+ Add paths")}
                </button>
              ) : null}
            </div>
          )
        ) : (
          <ul className="flex flex-col gap-1.5">
            {SESSION_CAPABILITIES.map((definition) => {
              const enabled = capabilities.includes(definition.id);
              const label = t(definition.label);
              const Icon = CAPABILITY_ICONS[definition.id] ?? Shield;
              const description = enabled
                ? t(definition.descriptionOn)
                : t(definition.descriptionOff);
              return (
                <li
                  key={definition.id}
                  data-testid={`access-scope-capability-${definition.id}`}
                  className="flex items-center gap-2 rounded-md border border-border bg-surface px-2 py-1.5"
                >
                  <span
                    aria-hidden="true"
                    className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-surface text-muted-foreground"
                  >
                    <Icon className="size-3.5" />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate text-[11px] font-medium text-foreground">
                        {label}
                      </span>
                      {definition.risk === "high" ? (
                        <span
                          data-testid={`access-scope-risk-${definition.id}`}
                          className="shrink-0 rounded border border-danger/30 bg-danger-surface px-1.5 py-0 text-[10px] font-medium text-danger"
                        >
                          {t("High risk")}
                        </span>
                      ) : null}
                      {definition.badge ? (
                        <span className="shrink-0 rounded border border-success/30 bg-success-surface px-1.5 py-0 text-[10px] font-medium text-success">
                          {t(definition.badge)}
                        </span>
                      ) : null}
                    </span>
                    <span
                      title={description}
                      className="truncate text-[10px] text-muted-foreground"
                    >
                      {description}
                    </span>
                  </span>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enabled}
                    aria-label={label}
                    onClick={() =>
                      void toggleCapability(definition.id, !enabled)
                    }
                    className={cn(
                      "relative h-4 w-8 shrink-0 cursor-pointer rounded-full p-0.5 transition-colors",
                      enabled ? "bg-accent" : "bg-border-strong",
                    )}
                  >
                    <span
                      className={cn(
                        "block size-3 rounded-full bg-white transition-transform",
                        enabled && "translate-x-4",
                      )}
                    />
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      {message ? (
        <div
          role={message.kind === "success" ? "status" : "alert"}
          data-testid="access-scope-default-message"
          data-kind={message.kind}
          className={cn(
            "mx-3 mt-2 rounded-md border px-2.5 py-1.5 text-[11px] leading-snug",
            message.kind === "success"
              ? "border-success/30 bg-success-surface text-success"
              : message.kind === "conflict"
                ? "border-warning/40 bg-warning-surface text-warning"
                : "border-danger/30 bg-danger-surface text-danger",
          )}
        >
          {message.text}
        </div>
      ) : null}

      <div className="mt-2 flex items-center justify-between gap-2 border-t border-border px-3 py-2">
        <div className="flex min-w-0 items-center gap-1.5 text-[11px] text-muted-foreground">
          {locked ? (
            <>
              <Lock aria-hidden="true" className="size-3.5 shrink-0" />
              <span className="truncate">{t("Defaults locked by policy")}</span>
            </>
          ) : (
            <span className="truncate">
              {differs ? t("Customized") : t("This session only")}
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {onResetToDefaults && hostDefaults && differs ? (
            <button
              type="button"
              disabled={busy}
              onClick={handleReset}
              className="h-6 cursor-pointer rounded-md border border-border px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-surface-muted disabled:cursor-not-allowed disabled:opacity-45"
            >
              {t("Reset")}
            </button>
          ) : null}
          {onSetAsDefault ? (
            <button
              type="button"
              disabled={setAsDefaultDisabled}
              title={setAsDefaultTitle}
              onClick={() => void handleSetAsDefault()}
              className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-md bg-foreground px-2 text-[11px] font-medium text-background transition-colors hover:bg-foreground/90 disabled:cursor-not-allowed disabled:opacity-45"
            >
              {saving ? (
                <Loader2
                  aria-hidden="true"
                  className="size-3 shrink-0 animate-spin"
                />
              ) : null}
              {saving ? t("Saving…") : t("Set as default")}
            </button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
