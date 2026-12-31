import type {
  AgentTeamAgentProfile,
  AgentTeamIsolationMode,
  AgentTeamPlaybookDefinition,
  AgentTeamWorkerSummary,
  AttachmentInfo,
  PermissionMode,
  ProviderSummary,
  ThreadArtifact,
} from "@braid/protocol-ts";
import { ChevronDown } from "lucide-react";
import type { RefObject } from "react";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type AgentTeamTaskPacketOptions,
  agentTeamIsolationModeForPolicy,
  agentTeamPermissionPolicyForMode,
  unmergedWorktreeWorkers,
  workerIdForShortId,
  workerShortId,
} from "./agent-team-runs";

/** The line-start Agent Team mention that activates the Task Packet drawer. */
export type ComposerTaskPacketTarget =
  | {
      kind: "agent";
      id: string;
      token: string;
      agent?: AgentTeamAgentProfile;
    }
  | {
      kind: "playbook";
      id: string;
      token: string;
      playbook?: AgentTeamPlaybookDefinition;
    }
  | {
      kind: "worker";
      id: string;
      token: string;
      shortId: string;
      worker?: AgentTeamWorkerSummary;
    };

/** Editable Task Packet options captured before quick dispatch. */
export type ComposerTaskPacketValue = AgentTeamTaskPacketOptions;

/** Blank Task Packet value before a target is selected. */
export function emptyComposerTaskPacketValue(): ComposerTaskPacketValue {
  return {
    includeRecentDigest: true,
    artifactRefs: [],
    upstreamWorkerIds: [],
    attachmentIds: [],
    provider: null,
    model: null,
    reasoningEffort: null,
    isolationMode: null,
    readScope: "",
    writeScope: "",
    verifyCommands: "",
    workspaceFromWorkerId: null,
  };
}

/**
 * Defaults for one detected line-start target: recent summary on, every pinned
 * artifact and draft attachment selected, and the agent's mapped isolation
 * mode (implementer under Supervised -> isolated worktree; reviewer mounts an
 * unmerged worktree read-only). A multi-target dispatch keeps isolation unset
 * so each target resolves its own mode unless the operator overrides it.
 */
export function defaultComposerTaskPacketValue(input: {
  target: ComposerTaskPacketTarget;
  permissionMode: PermissionMode;
  pinnedArtifactIds: readonly string[];
  draftAttachmentIds: readonly string[];
  inlineWorkerIds: readonly string[];
  workers?: readonly AgentTeamWorkerSummary[];
  /** Multiple targets resolve their own isolation unless the operator picks one. */
  multiTarget?: boolean;
}): ComposerTaskPacketValue {
  const multiTarget = input.multiTarget === true;
  const unmerged = unmergedWorktreeWorkers(input.workers);
  const reviewerMount =
    !multiTarget &&
    input.target.kind === "agent" &&
    input.target.id === "reviewer"
      ? unmerged[0]
      : undefined;
  const isolationMode =
    !multiTarget && input.target.kind === "agent"
      ? agentTeamIsolationModeForPolicy(
          agentTeamPermissionPolicyForMode(
            input.permissionMode,
            input.target.id,
          ),
          { workspaceFromWorkerId: reviewerMount?.worker_id ?? null },
        )
      : null;
  return {
    ...emptyComposerTaskPacketValue(),
    includeRecentDigest: true,
    artifactRefs: [...input.pinnedArtifactIds],
    upstreamWorkerIds: [...input.inlineWorkerIds],
    attachmentIds: [...input.draftAttachmentIds],
    isolationMode,
    workspaceFromWorkerId: reviewerMount?.worker_id ?? null,
  };
}

export type ComposerTaskPacketDrawerProps = {
  target: ComposerTaskPacketTarget;
  /** Every dispatch target token; more than one shares all drawer settings. */
  targetTokens?: readonly string[];
  /** Whether the drawer is expanded; collapsed by default in Composer. */
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Root element ref, used by the composer to guard implicit Enter submit. */
  containerRef?: RefObject<HTMLDivElement | null>;
  value: ComposerTaskPacketValue;
  onChange: (next: ComposerTaskPacketValue) => void;
  pinnedArtifacts?: readonly ThreadArtifact[];
  workers?: readonly AgentTeamWorkerSummary[];
  attachments?: readonly AttachmentInfo[];
  providers?: readonly ProviderSummary[];
  /** Worker ids already referenced inline; shown as auto-selected upstream. */
  inlineWorkerIds?: readonly string[];
};

const FIELD_LABEL =
  "mb-1 block text-[10px] font-semibold tracking-wide text-muted-foreground uppercase";
const FIELD_CONTROL =
  "w-full rounded-md border border-border bg-surface-raised px-2 py-1 text-xs text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus";
const CHECKBOX_ROW =
  "inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-border bg-surface-muted px-2 py-1 text-[11px] text-foreground";
const SECTION_LABEL =
  "mb-1 text-[10px] font-semibold tracking-wide text-muted-foreground uppercase";

const ISOLATION_OPTIONS: readonly AgentTeamIsolationMode[] = [
  "isolated_worktree",
  "shared_write",
  "shared_read",
];

function isolationLabelKey(mode: AgentTeamIsolationMode): string {
  switch (mode) {
    case "isolated_worktree":
      return "Isolated worktree";
    case "shared_write":
      return "Shared write";
    case "shared_read":
      return "Shared read";
    default:
      return "Shared";
  }
}

function toggleSelection(
  values: readonly string[],
  id: string,
  selected: boolean,
): string[] {
  if (selected) {
    return values.includes(id) ? [...values] : [...values, id];
  }
  return values.filter((value) => value !== id);
}

/**
 * Compact collapsed Task Packet capsule shown above the composer for a
 * line-start `@agent`, `@playbook` or `@worker:<short_id>` target. Expanding it
 * reveals context checkboxes, engine override, isolation mode and scope /
 * verify fields; Escape dismisses it through the shared escape layer.
 */
export function ComposerTaskPacketDrawer({
  target,
  targetTokens,
  open,
  onOpenChange,
  containerRef,
  value,
  onChange,
  pinnedArtifacts = [],
  workers = [],
  attachments = [],
  providers = [],
  inlineWorkerIds = [],
}: ComposerTaskPacketDrawerProps) {
  const t = useT();
  useEscapeDismiss(open, () => onOpenChange(false));
  const dispatchTokens =
    targetTokens && targetTokens.length > 0
      ? [...targetTokens]
      : [target.token];
  const multiTarget = dispatchTokens.length > 1;

  const pinned = pinnedArtifacts.filter((artifact) => artifact.pinned);
  const unmerged = unmergedWorktreeWorkers(workers);
  const reviewerMountHint =
    target.kind === "agent" && target.id === "reviewer" ? unmerged : [];
  const mountWorker =
    (value.workspaceFromWorkerId
      ? workers.find(
          (worker) => worker.worker_id === value.workspaceFromWorkerId,
        )
      : undefined) ?? reviewerMountHint[0];
  const mountShortId = mountWorker
    ? workerShortId(mountWorker)
    : (value.workspaceFromWorkerId ?? "");

  const contextCount =
    (value.includeRecentDigest ? 1 : 0) +
    value.artifactRefs.length +
    value.upstreamWorkerIds.length +
    value.attachmentIds.length;

  const selectedProvider = providers.find(
    (provider) => provider.provider_id === value.provider,
  );
  const providerModels = selectedProvider?.models ?? [];
  const modelOptions =
    selectedProvider !== undefined
      ? providerModels
      : providers.flatMap((provider) => provider.models);
  const selectedModel = modelOptions.find(
    (model) => model.model_id === value.model,
  );
  const effortOptions = selectedModel?.reasoning_efforts ?? [];

  const update = (patch: Partial<ComposerTaskPacketValue>) => {
    onChange({ ...value, ...patch });
  };

  const capsuleParts = [
    t("Dispatch to {target}", { target: dispatchTokens.join(", ") }),
    mountWorker && target.kind === "agent" && target.id === "reviewer"
      ? t("Read-only mount @worker:{id}", { id: mountShortId })
      : "",
    value.provider
      ? `${value.provider}${value.model ? `/${value.model}` : ""}`
      : "",
    t("{count} context items", { count: contextCount }),
  ].filter((part) => part.length > 0);

  return (
    <div
      ref={containerRef}
      className="relative"
      data-testid="composer-task-packet"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button
          type="button"
          data-testid="task-packet-capsule"
          aria-expanded={open}
          aria-controls="composer-task-packet-drawer"
          className="inline-flex min-w-0 items-center gap-1.5 rounded-full border border-accent/45 bg-accent/10 px-2.5 py-1 text-[11.5px] font-medium text-accent transition-colors hover:bg-accent/15 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          onClick={() => onOpenChange(!open)}
        >
          <span className="truncate">{capsuleParts.join(" · ")}</span>
          <ChevronDown
            aria-hidden="true"
            className={cn(
              "size-3 shrink-0 transition-transform",
              open && "rotate-180",
            )}
          />
        </button>
        <span className="text-[11px] text-muted-foreground">
          {t("Collapsed by default; press Enter to send")}
        </span>
      </div>
      {multiTarget ? (
        <p
          data-testid="task-packet-shared-note"
          className="mt-1 text-[11px] leading-snug text-accent"
        >
          {t("Shared settings apply to all {count} targets: {targets}", {
            count: dispatchTokens.length,
            targets: dispatchTokens.join(", "),
          })}
        </p>
      ) : null}

      {open ? (
        <div
          id="composer-task-packet-drawer"
          role="dialog"
          aria-label={t("Task Packet")}
          data-testid="task-packet-drawer"
          className="mt-2 flex flex-col gap-2.5 rounded-[10px] border border-border-strong bg-surface p-3 text-xs"
        >
          <div>
            <div className={SECTION_LABEL}>
              {t("Handoff context (select to include)")}
            </div>
            <div className="flex flex-wrap gap-1.5">
              <label className={CHECKBOX_ROW}>
                <input
                  type="checkbox"
                  checked={value.includeRecentDigest}
                  onChange={(event) =>
                    update({ includeRecentDigest: event.target.checked })
                  }
                />
                <span>{t("Main Session recent summary")}</span>
              </label>
              {pinned.map((artifact) => {
                const checked = value.artifactRefs.includes(
                  artifact.artifact_id,
                );
                return (
                  <label key={artifact.artifact_id} className={CHECKBOX_ROW}>
                    <input
                      type="checkbox"
                      checked={checked}
                      onChange={(event) =>
                        update({
                          artifactRefs: toggleSelection(
                            value.artifactRefs,
                            artifact.artifact_id,
                            event.target.checked,
                          ),
                        })
                      }
                    />
                    <span className="truncate">
                      {t("Artifact: {name}", {
                        name: artifact.title || artifact.path,
                      })}
                    </span>
                  </label>
                );
              })}
              {workers.map((worker) => {
                const inlineReferenced = inlineWorkerIds.includes(
                  worker.worker_id,
                );
                return (
                  <label
                    key={worker.worker_id}
                    className={CHECKBOX_ROW}
                    title={
                      inlineReferenced
                        ? t("Referenced inline in the message")
                        : undefined
                    }
                  >
                    <input
                      type="checkbox"
                      checked={
                        value.upstreamWorkerIds.includes(worker.worker_id) ||
                        inlineReferenced
                      }
                      onChange={(event) =>
                        update({
                          upstreamWorkerIds: toggleSelection(
                            value.upstreamWorkerIds,
                            worker.worker_id,
                            event.target.checked,
                          ),
                        })
                      }
                    />
                    <span className="truncate">
                      {t("Upstream @worker:{id}", {
                        id: workerShortId(worker),
                      })}
                    </span>
                  </label>
                );
              })}
              {attachments.map((attachment) => (
                <label key={attachment.attachment_id} className={CHECKBOX_ROW}>
                  <input
                    type="checkbox"
                    checked={value.attachmentIds.includes(
                      attachment.attachment_id,
                    )}
                    onChange={(event) =>
                      update({
                        attachmentIds: toggleSelection(
                          value.attachmentIds,
                          attachment.attachment_id,
                          event.target.checked,
                        ),
                      })
                    }
                  />
                  <span className="truncate">{attachment.name}</span>
                </label>
              ))}
            </div>
            {pinned.length === 0 ? (
              <p className="mt-1 text-[11px] text-muted-foreground">
                {t("No pinned artifacts.")}
              </p>
            ) : null}
          </div>

          {reviewerMountHint.length > 0 ? (
            <div>
              <p
                data-testid="task-packet-reviewer-mount-hint"
                className="rounded-md border border-accent/35 bg-accent/10 px-2 py-1 text-[11px] text-accent"
              >
                {t("Read-only direct mount of @worker:{id} isolated worktree", {
                  id: mountShortId,
                })}
              </p>
              <label className="mt-1.5 block">
                <span className={FIELD_LABEL}>{t("Review workspace")}</span>
                <select
                  aria-label={t("Review workspace")}
                  className={FIELD_CONTROL}
                  value={value.workspaceFromWorkerId ?? ""}
                  onChange={(event) =>
                    update({
                      workspaceFromWorkerId: event.target.value || null,
                      isolationMode: event.target.value
                        ? "shared_read"
                        : value.isolationMode,
                    })
                  }
                >
                  <option value="">{t("Shared read only")}</option>
                  {reviewerMountHint.map((worker) => (
                    <option key={worker.worker_id} value={worker.worker_id}>
                      {t("Read-only mount @worker:{id}", {
                        id: workerShortId(worker),
                      })}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          ) : null}

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            <label>
              <span className={FIELD_LABEL}>{t("Provider")}</span>
              <select
                aria-label={t("Provider")}
                className={FIELD_CONTROL}
                value={value.provider ?? ""}
                onChange={(event) =>
                  update({
                    provider: event.target.value || null,
                    model: null,
                    reasoningEffort: null,
                  })
                }
              >
                <option value="">{t("Inherit agent default")}</option>
                {providers.map((provider) => (
                  <option
                    key={provider.provider_id}
                    value={provider.provider_id}
                  >
                    {provider.display_name || provider.provider_id}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <span className={FIELD_LABEL}>{t("Model")}</span>
              <select
                aria-label={t("Model")}
                className={FIELD_CONTROL}
                value={value.model ?? ""}
                onChange={(event) =>
                  update({
                    model: event.target.value || null,
                    reasoningEffort: null,
                  })
                }
              >
                <option value="">{t("Inherit agent default")}</option>
                {modelOptions.map((model) => (
                  <option key={model.model_id} value={model.model_id}>
                    {model.display_name || model.model_id}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <span className={FIELD_LABEL}>{t("Reasoning effort")}</span>
              <select
                aria-label={t("Reasoning effort")}
                className={FIELD_CONTROL}
                value={value.reasoningEffort ?? ""}
                onChange={(event) =>
                  update({ reasoningEffort: event.target.value || null })
                }
              >
                <option value="">{t("Inherit agent default")}</option>
                {effortOptions.map((effort) => (
                  <option key={effort} value={effort}>
                    {effort}
                  </option>
                ))}
              </select>
            </label>
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label>
              <span className={FIELD_LABEL}>{t("Isolation mode")}</span>
              <select
                aria-label={t("Isolation mode")}
                className={FIELD_CONTROL}
                value={value.isolationMode ?? ""}
                onChange={(event) =>
                  update({
                    isolationMode:
                      (event.target.value as AgentTeamIsolationMode) || null,
                  })
                }
              >
                <option value="">{t("Auto")}</option>
                {ISOLATION_OPTIONS.map((mode) => (
                  <option key={mode} value={mode}>
                    {t(isolationLabelKey(mode))}
                  </option>
                ))}
              </select>
            </label>
            <label>
              <span className={FIELD_LABEL}>{t("Write scope")}</span>
              <input
                type="text"
                aria-label={t("Write scope")}
                className={FIELD_CONTROL}
                placeholder={t("Comma or newline separated")}
                value={value.writeScope}
                onChange={(event) => update({ writeScope: event.target.value })}
              />
            </label>
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <label>
              <span className={FIELD_LABEL}>{t("Read scope")}</span>
              <input
                type="text"
                aria-label={t("Read scope")}
                className={FIELD_CONTROL}
                placeholder={t("Comma or newline separated")}
                value={value.readScope}
                onChange={(event) => update({ readScope: event.target.value })}
              />
            </label>
            <label>
              <span className={FIELD_LABEL}>{t("Verify commands")}</span>
              <textarea
                aria-label={t("Verify commands")}
                className={cn(FIELD_CONTROL, "min-h-14 resize-y font-mono")}
                placeholder={t("One command per line")}
                value={value.verifyCommands}
                onChange={(event) =>
                  update({ verifyCommands: event.target.value })
                }
              />
            </label>
          </div>
        </div>
      ) : null}
    </div>
  );
}

/** Resolves a worker short id to a full worker id for testable callers. */
export function resolveTaskPacketWorkerId(
  shortId: string,
  workers: readonly AgentTeamWorkerSummary[],
): string {
  return workerIdForShortId(shortId, workers);
}
