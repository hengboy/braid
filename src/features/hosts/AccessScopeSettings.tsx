import type {
  AccessScopeDefaultGrant,
  HostAccessScopeDefaults,
  PathAccessMode,
  PathPreflightResult,
  QuickPresetDir,
  SessionCapability,
  SessionPathGrant,
} from "@braid/protocol-ts";
import {
  Bot,
  Cloud,
  Container,
  Database,
  File,
  Folder,
  GitBranch,
  Globe,
  KeyRound,
  Lock,
  type LucideIcon,
  Monitor,
  Package,
  Shield,
  Terminal,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { describeError } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  AuthorizedPathsModal,
  normalizeSessionCapabilities,
  SESSION_CAPABILITIES,
  shortenHome,
  toggleSessionCapability,
  verdictFromPreflight,
} from "../thread";

export type HostAccessDefaultsUpdateInput = {
  grants: AccessScopeDefaultGrant[];
  capabilities: SessionCapability[];
  expectedRevision: number;
};

export type HostAccessDefaultsUpdateResult =
  | { ok: true; defaults: HostAccessScopeDefaults }
  | {
      ok: false;
      error: string;
      conflict: boolean;
      forbidden?: boolean;
      latest?: HostAccessScopeDefaults;
    };

export type AccessScopeSettingsProps = {
  /** Persisted host defaults for new sessions; absent renders empty defaults. */
  defaults?: HostAccessScopeDefaults;
  /** Saves host defaults; absent keeps the panel read-only for local drafts. */
  onUpdate?: (
    input: HostAccessDefaultsUpdateInput,
  ) => Promise<HostAccessDefaultsUpdateResult>;
  /** Host preflight for paths picked from the Authorized Paths modal. */
  onPreflightPath?: (path: string) => Promise<PathPreflightResult>;
  quickPresets?: QuickPresetDir[];
  onPickExternalPath?: (kind: "file" | "directory") => Promise<string | null>;
};

type Draft = {
  grants: AccessScopeDefaultGrant[];
  capabilities: SessionCapability[];
};

const EMPTY_DEFAULTS: HostAccessScopeDefaults = {
  grants: [],
  capabilities: [],
  revision: 0,
  locked: false,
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

function draftFrom(defaults: HostAccessScopeDefaults): Draft {
  return {
    grants: defaults.grants.map((grant) => ({ ...grant })),
    capabilities: normalizeSessionCapabilities(defaults.capabilities),
  };
}

function grantKey(grant: AccessScopeDefaultGrant): string {
  return `${grant.canonical_path}\u0000${grant.access_mode}\u0000${
    grant.is_directory ? "dir" : "file"
  }`;
}

/** Compares paths+modes and capabilities as sets, ignoring list order. */
function sameDraft(
  left: Pick<HostAccessScopeDefaults, "grants" | "capabilities">,
  right: Pick<HostAccessScopeDefaults, "grants" | "capabilities">,
): boolean {
  if (left.grants.length !== right.grants.length) {
    return false;
  }
  const leftCapabilities = normalizeSessionCapabilities(left.capabilities);
  const rightCapabilities = normalizeSessionCapabilities(right.capabilities);
  if (leftCapabilities.length !== rightCapabilities.length) {
    return false;
  }
  const grantSet = new Set(left.grants.map(grantKey));
  if (!right.grants.every((grant) => grantSet.has(grantKey(grant)))) {
    return false;
  }
  const capabilitySet = new Set(leftCapabilities);
  return rightCapabilities.every((capability) => capabilitySet.has(capability));
}

/**
 * Settings -> Access Scope: edits the defaults every new session on this host
 * inherits. Existing sessions keep the scope they were created with.
 */
export function AccessScopeSettings({
  defaults: defaultsProp,
  onUpdate,
  onPreflightPath,
  quickPresets = [],
  onPickExternalPath,
}: AccessScopeSettingsProps) {
  const t = useT();
  const defaults = defaultsProp ?? EMPTY_DEFAULTS;
  const [serverDefaults, setServerDefaults] =
    useState<HostAccessScopeDefaults>(defaults);
  const [draft, setDraft] = useState<Draft>(() => draftFrom(defaults));
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [conflict, setConflict] = useState(false);
  const [forbiddenLock, setForbiddenLock] = useState(false);
  const [pathsOpen, setPathsOpen] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);
  const seenDefaults = useRef(defaults);
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const serverDefaultsRef = useRef(serverDefaults);
  serverDefaultsRef.current = serverDefaults;

  useEffect(() => {
    const previous = seenDefaults.current;
    if (defaults === previous) {
      return;
    }
    seenDefaults.current = defaults;
    const currentDraft = draftRef.current;
    const currentServer = serverDefaultsRef.current;
    const draftsEqualServer = sameDraft(currentDraft, currentServer);
    const contentChanged =
      defaults.revision !== currentServer.revision ||
      !sameDraft(draftFrom(defaults), draftFrom(currentServer));
    if (!contentChanged) {
      setServerDefaults(defaults);
      return;
    }
    if (draftsEqualServer || sameDraft(currentDraft, draftFrom(defaults))) {
      setServerDefaults(defaults);
      setDraft(draftFrom(defaults));
      setConflict(false);
      setSaveError(null);
      setSaved(false);
      return;
    }
    setServerDefaults(defaults);
    setConflict(true);
    setSaveError(null);
    setSaved(false);
  }, [defaults]);

  const locked = serverDefaults.locked || forbiddenLock;
  const dirty = !sameDraft(draft, serverDefaults);

  const editDraft = (update: (current: Draft) => Draft) => {
    setDraft(update);
    setSaved(false);
  };

  const togglePathMode = (canonicalPath: string) => {
    if (locked) {
      return;
    }
    setAddError(null);
    editDraft((current) => ({
      ...current,
      grants: current.grants.map((grant) =>
        grant.canonical_path === canonicalPath
          ? {
              ...grant,
              access_mode:
                grant.access_mode === "read_write" ? "read_only" : "read_write",
            }
          : grant,
      ),
    }));
  };

  const revokePath = (canonicalPath: string) => {
    if (locked) {
      return;
    }
    setAddError(null);
    editDraft((current) => ({
      ...current,
      grants: current.grants.filter(
        (grant) => grant.canonical_path !== canonicalPath,
      ),
    }));
  };

  const setCapability = (capability: SessionCapability, enabled: boolean) => {
    if (locked) {
      return;
    }
    editDraft((current) => ({
      ...current,
      capabilities: toggleSessionCapability(
        current.capabilities,
        capability,
        enabled,
      ),
    }));
  };

  const addPath = async (path: string, accessMode: PathAccessMode) => {
    if (locked) {
      return;
    }
    setAddError(null);
    if (!onPreflightPath) {
      setAddError(t("Host preflight failed"));
      return;
    }
    let result: PathPreflightResult;
    try {
      result = await onPreflightPath(path);
    } catch {
      setAddError(t("Host preflight failed"));
      return;
    }
    const verdict = verdictFromPreflight(result, path);
    if (verdict.verdict === "blocked") {
      setAddError(result.reason ?? t("Blocked by host policy"));
      return;
    }
    if (verdict.verdict === "already") {
      return;
    }
    const canonical = result.canonical_path ?? path;
    editDraft((current) => {
      if (current.grants.some((grant) => grant.canonical_path === canonical)) {
        return current;
      }
      return {
        ...current,
        grants: [
          ...current.grants,
          {
            canonical_path: canonical,
            is_directory: result.is_directory,
            access_mode: accessMode,
          },
        ],
      };
    });
  };

  const save = async (expectedRevision: number) => {
    if (!onUpdate || saving || locked) {
      return;
    }
    setSaving(true);
    setSaved(false);
    setSaveError(null);
    let result: HostAccessDefaultsUpdateResult;
    try {
      result = await onUpdate({
        grants: draftRef.current.grants,
        capabilities: draftRef.current.capabilities,
        expectedRevision,
      });
    } catch (error) {
      result = {
        ok: false,
        error: describeError(error, t("Save failed")),
        conflict: false,
      };
    }
    setSaving(false);
    if (result.ok) {
      const updated = result.defaults;
      setServerDefaults(updated);
      setDraft(draftFrom(updated));
      setConflict(false);
      setSaveError(null);
      setSaved(true);
      setForbiddenLock(false);
      return;
    }
    if (result.latest) {
      setServerDefaults(result.latest);
    }
    if (result.forbidden || result.latest?.locked === true) {
      setForbiddenLock(result.forbidden === true);
      setConflict(false);
      setSaveError(null);
      return;
    }
    if (result.conflict) {
      setConflict(true);
      setSaveError(null);
      return;
    }
    setConflict(false);
    setSaveError(result.error || t("Save failed"));
  };

  const refreshLatest = () => {
    setDraft(draftFrom(serverDefaults));
    setConflict(false);
    setSaveError(null);
    setSaved(false);
    setAddError(null);
  };

  const discard = () => {
    setDraft(draftFrom(serverDefaults));
    setConflict(false);
    setSaveError(null);
    setSaved(false);
    setAddError(null);
  };

  const statusText = saving
    ? t("Saving…")
    : saveError
      ? t("Save failed, changes not applied")
      : dirty
        ? t("Unsaved changes")
        : t("All changes saved");

  const modalGrants: SessionPathGrant[] = draft.grants.map((grant) => ({
    grant_id: grant.canonical_path,
    canonical_path: grant.canonical_path,
    is_directory: grant.is_directory,
    access_mode: grant.access_mode,
    scope: "session",
    source: "user_template",
    source_turn_id: null,
    policy_epoch: 0,
    created_at: 0,
    updated_at: 0,
  }));

  const sshAgentAccess = draft.capabilities.includes("signing");

  return (
    <div data-testid="access-scope-settings" className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="text-sm font-semibold text-foreground">
            {t("Access Scope")}
          </h3>
          <Badge tone="info" className="px-1.5 py-0 text-[10px]">
            {t("New session defaults")}
          </Badge>
        </div>
        <p className="text-xs leading-relaxed text-muted-foreground">
          {t(
            "New sessions on this host inherit these paths and capabilities automatically. Existing sessions keep the scope they were created with.",
          )}
        </p>
      </div>

      {locked ? (
        <div
          data-testid="access-scope-locked-banner"
          className="flex items-start gap-2 rounded-lg border border-border bg-surface-muted px-3 py-2.5"
        >
          <Lock
            aria-hidden="true"
            className="mt-0.5 size-4 shrink-0 text-muted-foreground"
          />
          <div className="flex flex-col gap-0.5">
            <span className="text-xs font-medium text-foreground">
              {t("Defaults are managed by host policy and read-only")}
            </span>
            <span className="text-[11px] leading-snug text-muted-foreground">
              {t(
                "Single-session edits are still available from the composer's Access Scope popover.",
              )}
            </span>
          </div>
        </div>
      ) : null}

      <section
        data-testid="access-scope-workspace"
        className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-3"
      >
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-medium text-foreground">
            {t("New session workspace")}
          </span>
          <Badge tone="neutral" className="px-1.5 py-0 font-mono text-[10px]">
            {t("RW · inherent")}
          </Badge>
        </div>
        <p className="text-[11px] text-muted-foreground">
          {t("Other sessions, $HOME and ~/.braid core state are blocked.")}
        </p>
      </section>

      <section
        data-testid="access-scope-paths"
        className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-3"
      >
        <h4 className="text-xs font-medium text-foreground">
          {t("Authorized Paths ({count})", {
            count: draft.grants.length,
          })}
        </h4>
        {draft.grants.length === 0 ? (
          <div className="flex flex-col gap-2 rounded-md border border-dashed border-border px-3 py-4 text-center text-[11px] text-muted-foreground">
            <span>{t("Restricted to this session workspace only.")}</span>
            <Button
              size="sm"
              variant="secondary"
              className="w-full"
              disabled={locked}
              onClick={() => setPathsOpen(true)}
            >
              {t("+ Add paths")}
            </Button>
          </div>
        ) : (
          <>
            <ul className="flex flex-col gap-1.5">
              {draft.grants.map((grant) => {
                const readWrite = grant.access_mode === "read_write";
                return (
                  <li
                    key={grant.canonical_path}
                    data-testid="access-scope-path-row"
                    className="flex items-center gap-2 rounded-md border border-border bg-surface-raised px-2 py-1.5"
                  >
                    <span
                      aria-hidden="true"
                      className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-surface text-muted-foreground"
                    >
                      {grant.is_directory ? (
                        <Folder className="size-3.5" />
                      ) : (
                        <File className="size-3.5" />
                      )}
                    </span>
                    <span
                      dir="rtl"
                      title={grant.canonical_path}
                      className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground"
                      style={{ textAlign: "left" }}
                    >
                      <bdi dir="ltr">{shortenHome(grant.canonical_path)}</bdi>
                    </span>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        disabled={locked}
                        aria-label={t("Toggle access mode for {path}", {
                          path: grant.canonical_path,
                        })}
                        title={t("Switch RO / RW")}
                        onClick={() => togglePathMode(grant.canonical_path)}
                        className={cn(
                          "rounded border px-1.5 py-0 font-mono text-[10px] font-medium disabled:cursor-not-allowed disabled:opacity-45",
                          readWrite
                            ? "border-warning/30 bg-warning-surface text-warning"
                            : "border-accent/30 bg-accent/15 text-accent",
                        )}
                      >
                        {readWrite ? t("RW") : t("RO")}
                      </button>
                      <button
                        type="button"
                        disabled={locked}
                        aria-label={t("Revoke {path}", {
                          path: grant.canonical_path,
                        })}
                        title={t("Revoke access")}
                        onClick={() => revokePath(grant.canonical_path)}
                        className="inline-flex size-5 items-center justify-center rounded text-xs text-muted-foreground hover:text-danger disabled:cursor-not-allowed disabled:opacity-45"
                      >
                        ×
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
            <Button
              size="sm"
              variant="secondary"
              className="w-full"
              disabled={locked}
              onClick={() => setPathsOpen(true)}
            >
              {t("+ Add paths")}
            </Button>
          </>
        )}
        {addError ? (
          <p
            role="alert"
            data-testid="access-scope-add-error"
            className="text-[11px] text-danger"
          >
            {addError}
          </p>
        ) : null}
      </section>

      <section
        data-testid="access-scope-capabilities"
        className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-3"
      >
        <h4 className="text-xs font-medium text-foreground">
          {t("Session Capabilities")}
        </h4>
        <div className="grid grid-cols-2 gap-2">
          {SESSION_CAPABILITIES.map((definition) => {
            const Icon = CAPABILITY_ICONS[definition.id] ?? Shield;
            const enabled = draft.capabilities.includes(definition.id);
            const label = t(definition.label);
            return (
              <div
                key={definition.id}
                data-testid={`access-scope-capability-${definition.id}`}
                className="flex min-w-0 flex-col gap-1.5 rounded-md border border-border bg-surface-raised p-2"
              >
                <div className="flex items-start justify-between gap-2">
                  <span className="flex min-w-0 items-center gap-1.5">
                    <span
                      aria-hidden="true"
                      className="flex size-6 shrink-0 items-center justify-center rounded-md border border-border bg-surface text-muted-foreground"
                    >
                      <Icon className="size-3.5" />
                    </span>
                    <span className="truncate text-[11px] font-medium text-foreground">
                      {label}
                    </span>
                  </span>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enabled}
                    aria-label={label}
                    disabled={locked}
                    onClick={() => setCapability(definition.id, !enabled)}
                    className={cn(
                      "relative h-4 w-8 shrink-0 rounded-full p-0.5 transition-colors disabled:cursor-not-allowed disabled:opacity-45",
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
                </div>
                <p className="text-[10px] leading-snug text-muted-foreground">
                  {enabled
                    ? t(definition.descriptionOn)
                    : t(definition.descriptionOff)}
                </p>
                {definition.risk === "high" || definition.badge ? (
                  <span className="flex flex-wrap gap-1">
                    {definition.risk === "high" ? (
                      <span
                        data-testid={`access-scope-risk-${definition.id}`}
                        className="w-fit rounded border border-danger/30 bg-danger-surface px-1.5 py-0 text-[10px] font-medium text-danger"
                      >
                        {t("High risk")}
                      </span>
                    ) : null}
                    {definition.badge ? (
                      <span className="w-fit rounded border border-success/30 bg-success-surface px-1.5 py-0 text-[10px] font-medium text-success">
                        {t(definition.badge)}
                      </span>
                    ) : null}
                  </span>
                ) : null}
              </div>
            );
          })}
        </div>
      </section>

      <section
        data-testid="access-scope-escape-hatch"
        className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-3"
      >
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-xs font-medium text-foreground">
            {t("Workspace isolation escape hatch (single session)")}
          </span>
          <Badge tone="warning" className="px-1.5 py-0 text-[10px]">
            {t("Single-session only")}
          </Badge>
        </div>
        <p className="text-[11px] leading-snug text-muted-foreground">
          {t(
            "Defaults always use strict workspace isolation. The escape hatch lives only in the new-session popover's ⋯ menu and is never saved in defaults.",
          )}
        </p>
      </section>

      <div
        data-testid="access-scope-save-bar"
        className="sticky -bottom-5 z-10 -mx-5 mt-1 flex flex-col gap-2 border-t border-border bg-surface-raised px-5 py-3"
      >
        {conflict ? (
          <div
            role="alert"
            data-testid="access-scope-conflict"
            className="flex flex-col gap-2 rounded-md border border-warning/40 bg-warning-surface px-3 py-2 text-xs text-warning"
          >
            <span className="font-medium">
              {t(
                "Defaults were updated in another session (revision {revision})",
                {
                  revision: serverDefaults.revision,
                },
              )}
            </span>
            <div className="flex flex-wrap gap-2">
              <Button
                size="sm"
                variant="secondary"
                disabled={saving}
                onClick={refreshLatest}
              >
                {t("Refresh latest (discard draft)")}
              </Button>
              <Button
                size="sm"
                disabled={saving || !onUpdate}
                onClick={() => void save(serverDefaults.revision)}
              >
                {t("Overwrite and save")}
              </Button>
            </div>
          </div>
        ) : null}
        {saveError && !conflict ? (
          <div
            role="alert"
            data-testid="access-scope-save-error"
            className="flex flex-col gap-1 rounded-md border border-danger/30 bg-danger-surface px-3 py-2 text-xs text-danger"
          >
            <span className="font-medium">
              {t("Save failed, changes not applied")}
            </span>
            <span className="leading-snug">{saveError}</span>
          </div>
        ) : null}
        {locked ? (
          <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
            <Lock aria-hidden="true" className="size-3.5 shrink-0" />
            <span>{t("Managed by host policy · Read-only")}</span>
          </div>
        ) : (
          <div className="flex items-center justify-between gap-3">
            <div className="flex min-w-0 items-center gap-2">
              <span className="truncate text-[11px] text-muted-foreground">
                {statusText}
              </span>
              {saved && !dirty && !saving && !saveError ? (
                <Badge tone="success" className="px-1.5 py-0 text-[10px]">
                  {t("Saved")}
                </Badge>
              ) : null}
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                size="sm"
                variant="ghost"
                disabled={(!dirty && !conflict && !saveError) || saving}
                onClick={discard}
              >
                {t("Discard")}
              </Button>
              <Button
                size="sm"
                disabled={!dirty || saving || locked || !onUpdate || conflict}
                onClick={() => void save(serverDefaults.revision)}
              >
                {saveError ? t("Retry save") : t("Save as default")}
              </Button>
            </div>
          </div>
        )}
      </div>

      <AuthorizedPathsModal
        open={pathsOpen}
        onOpenChange={setPathsOpen}
        grants={modalGrants}
        quickPresets={quickPresets}
        projects={[]}
        currentProjectId={null}
        sshAgentAccess={sshAgentAccess}
        capabilities={draft.capabilities}
        workspaceRoot={null}
        onAddPathGrant={addPath}
        onRevokePathGrant={revokePath}
        onSetCapability={setCapability}
        onSetSshAgentAccess={(enabled) => setCapability("signing", enabled)}
        onPreflightPath={onPreflightPath}
        onPickExternalPath={onPickExternalPath}
      />
    </div>
  );
}
