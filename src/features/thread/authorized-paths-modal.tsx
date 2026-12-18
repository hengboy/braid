import type {
  PathAccessMode,
  PathGrantSource,
  PathPreflightResult,
  Project,
  QuickPresetDir,
  SessionCapability,
  SessionPathGrant,
} from "@braid/protocol-ts";
import { Check } from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type DetectedPath,
  isTranslatablePathReason,
  localPathVerdict,
  shortenHome,
  verdictFromPreflight,
} from "./authorized-paths";
import {
  normalizeSessionCapabilities,
  SESSION_CAPABILITIES,
} from "./sessionCapabilities";

export type AuthorizedPathsModalProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  grants: SessionPathGrant[];
  quickPresets?: QuickPresetDir[];
  projects?: Project[];
  currentProjectId?: string | null;
  sshAgentAccess: boolean;
  /** Full effective capability list; falls back to the legacy SSH flag when omitted. */
  capabilities?: readonly SessionCapability[];
  /** Session surfaces capabilities in the dialog; defaults leaves them to Settings. */
  target?: "session" | "defaults";
  workspaceRoot: string | null;
  onAddPathGrant?: (
    path: string,
    accessMode: PathAccessMode,
    source: PathGrantSource,
  ) => void | Promise<unknown>;
  onRevokePathGrant?: (grantId: string) => void | Promise<unknown>;
  onSetCapability?: (
    capability: SessionCapability,
    enabled: boolean,
  ) => void | Promise<unknown>;
  onSetSshAgentAccess?: (enabled: boolean) => void | Promise<unknown>;
  onPreflightPath?: (path: string) => Promise<PathPreflightResult>;
  onPickExternalPath?: (kind: "file" | "directory") => Promise<string | null>;
};

type PathCardProps = {
  label: string;
  path: string;
  checked: boolean;
  mode: PathAccessMode | null;
  disabled?: boolean;
  unavailable?: boolean;
  onClick: () => void;
};

const CHECKBOX_BASE =
  "mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-sm border";

/** Local verdict copy is stored as source keys so it re-translates live. */
type CustomPathVerdict = Omit<DetectedPath, "raw"> & { localReason?: boolean };

/** One preset or registered-project row a click adds or revokes. */
function PathCard({
  label,
  path,
  checked,
  mode,
  disabled = false,
  unavailable = false,
  onClick,
}: PathCardProps) {
  const t = useT();
  return (
    <button
      type="button"
      aria-pressed={checked}
      disabled={disabled}
      onClick={onClick}
      className={cn(
        "flex w-full items-start gap-2.5 rounded-lg border px-3 py-2.5 text-left transition-colors",
        checked
          ? "border-accent bg-accent/10"
          : "border-border bg-surface hover:border-border-strong",
        disabled && "cursor-not-allowed opacity-45",
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          CHECKBOX_BASE,
          checked
            ? "border-accent bg-accent text-accent-foreground"
            : "border-border-strong bg-surface-raised",
        )}
      >
        {checked ? <Check className="size-3" strokeWidth={3} /> : null}
      </span>
      <span className="min-w-0 flex-1">
        <span className="flex items-center justify-between gap-1.5">
          <span className="truncate text-xs font-medium text-foreground">
            {label}
          </span>
          {checked && mode ? (
            <span
              className={cn(
                "shrink-0 rounded border px-1.5 py-0 font-mono text-[10px] font-medium",
                mode === "read_write"
                  ? "border-warning/30 bg-warning-surface text-warning"
                  : "border-accent/30 bg-accent/15 text-accent",
              )}
            >
              {mode === "read_write" ? t("RW") : t("RO")}
            </span>
          ) : unavailable ? (
            <Badge tone="neutral" className="px-1.5 py-0 text-[10px]">
              {t("Unavailable")}
            </Badge>
          ) : null}
        </span>
        <span className="mt-0.5 block truncate font-mono text-[11px] text-muted-foreground">
          {shortenHome(path)}
        </span>
      </span>
    </button>
  );
}

/**
 * Session pre-authorization panel opened from the composer's authorized-paths
 * control. Every action is optional so the composer still renders before a
 * host wires its grant commands.
 */
export function AuthorizedPathsModal({
  open,
  onOpenChange,
  grants,
  quickPresets = [],
  projects = [],
  currentProjectId = null,
  sshAgentAccess,
  capabilities,
  target = "session",
  workspaceRoot,
  onAddPathGrant,
  onRevokePathGrant,
  onSetCapability,
  onSetSshAgentAccess,
  onPreflightPath,
  onPickExternalPath,
}: AuthorizedPathsModalProps) {
  const t = useT();
  const showCapabilities = target === "session";
  const enabledCapabilities = normalizeSessionCapabilities(
    capabilities ?? (sshAgentAccess ? ["signing"] : []),
  );
  const toggleCapability = (capability: SessionCapability, enabled: boolean) =>
    capability === "signing" && onSetSshAgentAccess
      ? onSetSshAgentAccess(enabled)
      : onSetCapability?.(capability, enabled);
  const [query, setQuery] = useState("");
  const [defaultMode, setDefaultMode] = useState<PathAccessMode>("read_only");
  const [customPath, setCustomPath] = useState("");
  const [customPreflightPending, setCustomPreflightPending] = useState(false);
  const [customVerdict, setCustomVerdict] = useState<CustomPathVerdict | null>(
    null,
  );

  // The local hint paints immediately; when the host wiring provides a
  // preflight, the pending state blocks Add until the host answers.
  useEffect(() => {
    const path = customPath.trim();
    setCustomPreflightPending(false);
    if (path === "") {
      setCustomVerdict(null);
      return;
    }
    setCustomVerdict({
      ...localPathVerdict(path, grants, workspaceRoot),
      localReason: true,
    });
    if (!onPreflightPath) {
      return;
    }
    setCustomPreflightPending(true);
    setCustomVerdict(null);
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void onPreflightPath(path)
        .then((result) => {
          if (!cancelled) {
            const verdict = verdictFromPreflight(result, path);
            setCustomVerdict(
              isTranslatablePathReason(verdict.reason)
                ? { ...verdict, localReason: true }
                : verdict,
            );
            setCustomPreflightPending(false);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setCustomVerdict({
              canonical: path,
              verdict: "blocked",
              reason: "Host preflight failed",
              localReason: true,
            });
            setCustomPreflightPending(false);
          }
        });
    }, 250);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [customPath, grants, onPreflightPath, workspaceRoot]);

  const needle = query.trim().toLowerCase();
  const matches = (label: string, path: string) =>
    needle === "" ||
    label.toLowerCase().includes(needle) ||
    path.toLowerCase().includes(needle);

  const visiblePresets = quickPresets.filter((preset) =>
    matches(preset.label, preset.path),
  );
  const visibleProjects = projects.filter(
    (project) =>
      project.project_id !== currentProjectId &&
      matches(project.name, project.root_path),
  );

  const customReasonSource = customVerdict?.reason ?? null;
  const renderedCustomReason =
    customReasonSource === null
      ? null
      : customVerdict?.localReason
        ? t(customReasonSource)
        : customReasonSource;

  const activeGrant = (path: string) =>
    grants.find(
      (grant) =>
        shortenHome(grant.canonical_path) === shortenHome(path) ||
        grant.canonical_path === path,
    );

  const toggleGrant = (path: string, source: PathGrantSource) => {
    const active = activeGrant(path);
    if (active) {
      void onRevokePathGrant?.(active.grant_id);
      return;
    }
    void onAddPathGrant?.(path, defaultMode, source);
  };

  const browse = () => {
    void onPickExternalPath?.("directory").then((picked) => {
      if (picked) {
        if (onPreflightPath) {
          setCustomPreflightPending(true);
          setCustomVerdict(null);
        }
        setCustomPath(picked);
      }
    });
  };

  const addCustom = () => {
    if (customPreflightPending || customVerdict?.verdict !== "grantable") {
      return;
    }
    void onAddPathGrant?.(
      customVerdict.canonical,
      defaultMode,
      "pre_grant_panel",
    );
    setCustomPath("");
    setCustomVerdict(null);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => onOpenChange(next)}
      title={t(
        showCapabilities
          ? "Authorized Paths & Capabilities"
          : "Authorized Paths",
      )}
      description={t(
        showCapabilities
          ? "Pre-authorize paths for this session before the agent asks. Defaults to read-only and persists with this thread."
          : "Pre-authorize paths for new sessions on this host before the agent asks. Defaults to read-only.",
      )}
      className="w-[min(42rem,92vw)] max-h-[86vh] overflow-y-auto"
      bodyClassName="space-y-4"
    >
      <div className="flex flex-wrap items-center gap-2">
        <Input
          type="text"
          aria-label={t("Search authorized paths")}
          placeholder={t(
            "Search quick presets, registered projects, or paths...",
          )}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          className="h-8 min-w-48 flex-1 text-xs"
        />
        <div className="flex items-center gap-1 text-xs">
          <span className="text-muted-foreground">{t("Default mode:")}</span>
          <button
            type="button"
            aria-pressed={defaultMode === "read_only"}
            onClick={() => setDefaultMode("read_only")}
            className={cn(
              "h-7 cursor-pointer rounded-md border px-2 text-xs font-medium",
              defaultMode === "read_only"
                ? "border-accent/30 bg-accent/15 text-accent"
                : "border-border text-foreground hover:bg-surface-muted",
            )}
          >
            {t("RO")}
          </button>
          <button
            type="button"
            aria-pressed={defaultMode === "read_write"}
            onClick={() => setDefaultMode("read_write")}
            className={cn(
              "h-7 cursor-pointer rounded-md border px-2 text-xs font-medium",
              defaultMode === "read_write"
                ? "border-warning/30 bg-warning-surface text-warning"
                : "border-border text-foreground hover:bg-surface-muted",
            )}
          >
            {t("RW")}
          </button>
        </div>
      </div>

      <section>
        <div className="mb-2 flex items-center justify-between gap-2">
          <h3 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">
            {t("Quick Presets")}
          </h3>
          <span className="text-[11px] text-muted-foreground">
            {t("Entire $HOME cannot be granted")}
          </span>
        </div>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          {visiblePresets.map((preset) => {
            const grant = activeGrant(preset.path);
            return (
              <PathCard
                key={preset.preset_id}
                label={preset.label}
                path={preset.path}
                checked={grant !== undefined}
                mode={grant?.access_mode ?? null}
                disabled={!preset.exists}
                unavailable={!preset.exists}
                onClick={() => toggleGrant(preset.path, "user_template")}
              />
            );
          })}
        </div>
        {visiblePresets.length === 0 ? (
          <p className="py-2 text-xs text-muted-foreground">
            {t("No matching presets.")}
          </p>
        ) : null}
      </section>

      <section>
        <div className="mb-2 flex items-center justify-between gap-2">
          <h3 className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">
            {t("Registered Projects")}
          </h3>
          <span className="text-[11px] text-muted-foreground">
            {t("Excludes other isolated worktrees")}
          </span>
        </div>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          {visibleProjects.map((project) => {
            const grant = activeGrant(project.root_path);
            return (
              <PathCard
                key={project.project_id}
                label={project.name}
                path={project.root_path}
                checked={grant !== undefined}
                mode={grant?.access_mode ?? null}
                onClick={() => toggleGrant(project.root_path, "project_ref")}
              />
            );
          })}
        </div>
        {visibleProjects.length === 0 ? (
          <p className="py-2 text-xs text-muted-foreground">
            {t("No matching projects.")}
          </p>
        ) : null}
      </section>

      <section>
        <h3 className="mb-2 text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">
          {t("Custom Path")}
        </h3>
        <div className="flex gap-2">
          <Input
            type="text"
            aria-label={t("Custom path")}
            placeholder={t(
              "Absolute path, e.g. /Users/you/data/reports or try ~/.ssh/id_ed25519",
            )}
            value={customPath}
            onChange={(event) => {
              const next = event.target.value;
              if (onPreflightPath && next.trim() !== "") {
                setCustomPreflightPending(true);
                setCustomVerdict(null);
              } else {
                setCustomPreflightPending(false);
              }
              setCustomPath(next);
            }}
            className="h-8 flex-1 font-mono text-xs"
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-8 shrink-0 px-2.5 text-xs"
            onClick={browse}
          >
            {t("Browse...")}
          </Button>
          <Button
            type="button"
            size="sm"
            className="h-8 shrink-0 px-3 text-xs"
            disabled={
              customPreflightPending || customVerdict?.verdict !== "grantable"
            }
            aria-busy={customPreflightPending || undefined}
            onClick={addCustom}
          >
            {t("Add")}
          </Button>
        </div>
        {customPreflightPending ? (
          <div className="mt-2 rounded-md border border-border bg-surface-muted px-2.5 py-1.5 text-xs text-muted-foreground">
            {t("Checking path…")}
          </div>
        ) : customVerdict ? (
          <div
            className={cn(
              "mt-2 rounded-md border px-2.5 py-1.5 text-xs",
              customVerdict.verdict === "blocked"
                ? "border-danger/30 bg-danger-surface text-danger"
                : customVerdict.verdict === "already"
                  ? "border-border bg-surface-muted text-muted-foreground"
                  : "border-success/30 bg-success-surface text-success",
            )}
          >
            {customVerdict.verdict === "blocked"
              ? t("Blocked by host policy: {reason}", {
                  reason: renderedCustomReason ?? t("blocked by host policy"),
                })
              : customVerdict.verdict === "already"
                ? (renderedCustomReason ??
                  t("Already in the current session scope."))
                : t("Will be added as {mode}", {
                    mode: defaultMode === "read_write" ? t("RW") : t("RO"),
                  })}
          </div>
        ) : null}
      </section>

      {showCapabilities ? (
        <section>
          <h3 className="mb-2 text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">
            {t("Session Capabilities")}
          </h3>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            {SESSION_CAPABILITIES.map((definition) => {
              const enabled = enabledCapabilities.includes(definition.id);
              const label = t(definition.label);
              return (
                <button
                  key={definition.id}
                  type="button"
                  aria-pressed={enabled}
                  aria-label={label}
                  onClick={() => void toggleCapability(definition.id, !enabled)}
                  className="flex w-full cursor-pointer items-start gap-2.5 rounded-lg border border-border bg-surface px-3 py-2.5 text-left transition-colors hover:border-border-strong"
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      CHECKBOX_BASE,
                      enabled
                        ? "border-accent bg-accent text-accent-foreground"
                        : "border-border-strong bg-surface-raised",
                    )}
                  >
                    {enabled ? (
                      <Check className="size-3" strokeWidth={3} />
                    ) : null}
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-medium text-foreground">
                        {label}
                      </span>
                      {definition.risk === "high" ? (
                        <Badge
                          tone="danger"
                          className="px-1.5 py-0 text-[10px]"
                        >
                          {t("High risk")}
                        </Badge>
                      ) : null}
                      {definition.badge ? (
                        <Badge
                          tone="success"
                          className="px-1.5 py-0 text-[10px]"
                        >
                          {t(definition.modalBadge ?? definition.badge)}
                        </Badge>
                      ) : null}
                    </span>
                    <span className="mt-0.5 block text-[11px] leading-relaxed text-muted-foreground">
                      {enabled
                        ? t(definition.descriptionOn)
                        : t(definition.descriptionOff)}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        </section>
      ) : null}

      <div className="flex items-center justify-between gap-2 border-t border-border pt-2.5 text-xs">
        <div className="text-muted-foreground">
          <strong className="text-foreground">{grants.length}</strong>{" "}
          {t(
            showCapabilities
              ? "paths authorized · Persisted for this session, active on next turn"
              : "paths authorized · Save as default to apply to new sessions",
          )}
        </div>
        <Button type="button" size="sm" onClick={() => onOpenChange(false)}>
          {t("Done")}
        </Button>
      </div>
    </Dialog>
  );
}
