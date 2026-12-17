import type {
  PathAccessMode,
  SessionAccessScope,
  SessionIsolationMode,
} from "@braid/protocol-ts";
import { Shield } from "lucide-react";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import { shortenHome } from "./authorized-paths";

export type AccessScopeSectionProps = {
  /** Effective isolation scope of the selected thread; absent hides the section. */
  scope?: SessionAccessScope | null;
  onUpdatePathGrantMode?: (
    grantId: string,
    accessMode: PathAccessMode,
  ) => void | Promise<unknown>;
  onRevokePathGrant?: (grantId: string) => void | Promise<unknown>;
  onSetSshAgentAccess?: (enabled: boolean) => void | Promise<unknown>;
  onSetIsolationMode?: (mode: SessionIsolationMode) => void | Promise<unknown>;
  /** Opens the composer's authorized-paths modal for quick multi-select. */
  onOpenAuthorizedPaths?: () => void;
};

/**
 * Session Access Scope card: the inherent workspace, authorized external paths,
 * the SSH agent capability and the per-session isolation escape hatch.
 */
export function AccessScopeSection({
  scope,
  onUpdatePathGrantMode,
  onRevokePathGrant,
  onSetSshAgentAccess,
  onSetIsolationMode,
  onOpenAuthorizedPaths,
}: AccessScopeSectionProps) {
  const [confirmingUnrestricted, setConfirmingUnrestricted] = useState(false);
  if (!scope) {
    return null;
  }
  const grants = scope.grants;
  const sshEnabled = scope.ssh_agent_access;
  const unrestricted = scope.isolation_mode === "unrestricted_override";
  return (
    <div data-testid="access-scope-section" className="flex flex-col gap-2">
      <div className="flex min-w-0 items-center gap-1.5">
        <Shield
          aria-hidden="true"
          className="size-3.5 shrink-0 text-muted-foreground"
        />
        <span className="text-xs font-semibold text-foreground">
          Access Scope
        </span>
        {onOpenAuthorizedPaths ? (
          <button
            type="button"
            onClick={onOpenAuthorizedPaths}
            className="ml-auto shrink-0 cursor-pointer text-[11px] font-medium text-accent hover:underline"
          >
            Manage
          </button>
        ) : null}
      </div>

      <div className="flex flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2">
        <div className="flex items-center justify-between gap-1 text-xs">
          <span className="truncate font-medium text-foreground">
            Current session workspace
          </span>
          <Badge
            tone={unrestricted ? "danger" : "neutral"}
            className="shrink-0 px-1.5 py-0 font-mono text-[10px]"
          >
            {unrestricted ? "Unrestricted" : "RW · inherent"}
          </Badge>
        </div>
        <p className="text-[11px] text-muted-foreground">
          {unrestricted
            ? "Full host filesystem access, including $HOME and other sessions."
            : "Other sessions, $HOME and ~/.braid core state are blocked."}
        </p>
      </div>

      <div className="flex flex-col gap-1.5">
        <div className="flex items-center justify-between text-[11px] text-muted-foreground">
          <span>{`Authorized Paths (${grants.length})`}</span>
          {grants.length > 0 ? (
            <span className="text-[10px]">Click to switch RO/RW</span>
          ) : null}
        </div>
        {grants.length === 0 ? (
          <div className="flex flex-col gap-2 rounded-lg border border-dashed border-border px-2.5 py-3 text-center text-[11px] text-muted-foreground">
            <span>Restricted to this session workspace only.</span>
            {onOpenAuthorizedPaths ? (
              <button
                type="button"
                onClick={onOpenAuthorizedPaths}
                className="h-7 w-full cursor-pointer rounded-md border border-border text-[11px] font-medium text-foreground hover:bg-surface-muted"
              >
                + Add paths
              </button>
            ) : null}
          </div>
        ) : (
          <>
            <ul className="flex flex-col gap-1.5">
              {grants.map((grant) => {
                const readWrite = grant.access_mode === "read_write";
                return (
                  <li
                    key={grant.grant_id}
                    className="flex flex-col gap-1 rounded-lg border border-border bg-surface px-2.5 py-2"
                  >
                    <div className="flex items-center justify-between gap-1.5">
                      <span
                        title={grant.canonical_path}
                        className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground"
                      >
                        {shortenHome(grant.canonical_path)}
                      </span>
                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          aria-label={`Toggle access mode for ${grant.canonical_path}`}
                          title="Switch RO / RW"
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
                          {readWrite ? "RW" : "RO"}
                        </button>
                        <button
                          type="button"
                          aria-label={`Revoke ${grant.canonical_path}`}
                          title="Revoke access"
                          onClick={() =>
                            void onRevokePathGrant?.(grant.grant_id)
                          }
                          className="inline-flex size-4 items-center justify-center rounded text-[11px] text-muted-foreground hover:text-danger"
                        >
                          ×
                        </button>
                      </div>
                    </div>
                    <span className="text-[10px] text-muted-foreground">
                      {grant.is_directory ? "Directory" : "File"} ·{" "}
                      {grant.source.replace(/_/gu, " ")}
                    </span>
                  </li>
                );
              })}
            </ul>
            {onOpenAuthorizedPaths ? (
              <button
                type="button"
                onClick={onOpenAuthorizedPaths}
                className="h-7 w-full cursor-pointer rounded-md border border-border text-[11px] font-medium text-foreground hover:bg-surface-muted"
              >
                + Add paths
              </button>
            ) : null}
          </>
        )}
      </div>

      <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface px-2.5 py-2">
        <div className="flex items-center justify-between gap-2">
          <span className="truncate text-xs font-medium text-foreground">
            SSH Agent Access
          </span>
          <button
            type="button"
            role="switch"
            aria-checked={sshEnabled}
            aria-label="SSH Agent Access"
            onClick={() => void onSetSshAgentAccess?.(!sshEnabled)}
            className={cn(
              "relative h-4 w-8 shrink-0 cursor-pointer rounded-full p-0.5 transition-colors",
              sshEnabled ? "bg-accent" : "bg-border-strong",
            )}
          >
            <span
              className={cn(
                "block size-3 rounded-full bg-white transition-transform",
                sshEnabled && "translate-x-4",
              )}
            />
          </button>
        </div>
        <p className="text-[11px] leading-snug text-muted-foreground">
          {sshEnabled
            ? "On: read-only ~/.ssh/config and ssh-agent signing."
            : "Off: ~/.ssh/config and ssh-agent are unavailable."}
        </p>
        <span className="w-fit rounded border border-success/30 bg-success-surface px-1.5 py-0 text-[10px] font-medium text-success">
          Private keys stay blocked
        </span>
      </div>

      {onSetIsolationMode ? (
        <div className="border-t border-border pt-2">
          {unrestricted ? (
            <button
              type="button"
              onClick={() => {
                setConfirmingUnrestricted(false);
                void onSetIsolationMode("strict");
              }}
              className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
            >
              <span>Restore workspace isolation</span>
              <span className="text-[10px] font-semibold text-danger">Off</span>
            </button>
          ) : confirmingUnrestricted ? (
            <div className="flex flex-col gap-1">
              <button
                type="button"
                onClick={() => {
                  setConfirmingUnrestricted(false);
                  void onSetIsolationMode("unrestricted_override");
                }}
                className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
              >
                <span>Confirm disable isolation</span>
                <span className="text-[10px] text-warning">Confirm</span>
              </button>
              <button
                type="button"
                onClick={() => setConfirmingUnrestricted(false)}
                className="flex w-full cursor-pointer items-center justify-center rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
              >
                Cancel
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => setConfirmingUnrestricted(true)}
              className="flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
            >
              <span>Disable isolation (escape hatch)</span>
              <span className="text-[10px] text-muted-foreground">
                Protected
              </span>
            </button>
          )}
        </div>
      ) : null}
    </div>
  );
}
