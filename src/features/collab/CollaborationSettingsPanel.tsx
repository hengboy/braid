import type {
  CollabPermissionPolicy,
  CollabPolicy,
  CollabPolicyUpdateParams,
  CollabRoleDeleteParams,
  CollabRoleListParams,
  CollabRoleListResult,
  CollabRolePreviewPromptParams,
  CollabRolePreviewPromptResult,
  CollabRoleProfile,
  CollabRoleResetParams,
  CollabRoleResetResult,
  CollabRoleUpsertInput,
  CollabRoleUpsertParams,
  CollabRoleUpsertResult,
  ProviderSummary,
} from "@braid/protocol-ts";
import { Users } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { providerFallbackName, providerLabel } from "@/lib/providers";
import { cn } from "@/lib/utils";

/** Override precedence scopes exposed by the Collaboration settings panel. */
export type CollabScope = "global" | "project" | "thread";

export const COLLAB_SCOPE_ORDER: readonly CollabScope[] = [
  "global",
  "project",
  "thread",
];

/**
 * RPC surface consumed by the Collaboration panel. Every method mirrors one
 * host RPC; mutation methods may return `null` when an older host or test
 * double omits the result payload, in which case the panel reloads the list.
 */
export type CollaborationRpc = {
  collabRoleList: (
    params?: CollabRoleListParams,
  ) => Promise<CollabRoleListResult | CollabRoleProfile[]>;
  collabRoleUpsert: (
    params: CollabRoleUpsertParams,
  ) => Promise<CollabRoleUpsertResult | null>;
  collabRoleReset: (
    params: CollabRoleResetParams,
  ) => Promise<CollabRoleResetResult | null>;
  collabRoleDelete: (params: CollabRoleDeleteParams) => Promise<{
    role_id: string;
    deleted: boolean;
    deleted_count: number;
  } | null>;
  collabRolePreviewPrompt: (
    params: CollabRolePreviewPromptParams,
  ) => Promise<CollabRolePreviewPromptResult | null>;
  collabPolicyUpdate: (
    params: CollabPolicyUpdateParams,
  ) => Promise<{ thread_id: string; policy: CollabPolicy } | null>;
};

export type CollaborationSettingsPanelProps = {
  rpc?: Partial<CollaborationRpc> | null;
  availableProviders?: readonly ProviderSummary[];
  projectId?: string | null;
  threadId?: string | null;
  policy?: CollabPolicy | null;
  initialScope?: CollabScope;
  onPolicyUpdated?: (threadId: string, policy: CollabPolicy) => void;
};

const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"] as const;

const PERMISSION_POLICIES: readonly CollabPermissionPolicy[] = [
  "read_only",
  "auto_write",
  "isolated_write",
];

const SELECT_CLASS =
  "h-8 w-full rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

const TEXTAREA_CLASS =
  "min-h-[96px] w-full resize-y rounded-md border border-border bg-surface-raised px-2 py-1.5 text-xs text-foreground transition-colors placeholder:text-muted-foreground/70 hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

const DEFAULT_POLICY: CollabPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_used: 0,
  review_rounds_limit: 2,
};

type RoleDraft = {
  displayName: string;
  provider: string;
  model: string;
  reasoningEffort: string;
  permissionPolicy: CollabPermissionPolicy;
  preferHeterogeneous: boolean;
  systemPrompt: string;
};

function normalizePolicy(
  value: CollabPermissionPolicy,
): CollabPermissionPolicy {
  return value === "auto_write" || value === "isolated_write"
    ? value
    : "read_only";
}

function draftFromRole(role: CollabRoleProfile): RoleDraft {
  return {
    displayName: role.display_name,
    provider: role.provider,
    model: role.model,
    reasoningEffort: role.reasoning_effort ?? "",
    permissionPolicy: normalizePolicy(role.permission_policy),
    preferHeterogeneous: role.prefer_heterogeneous,
    systemPrompt: role.system_prompt,
  };
}

function resolveScope(
  candidate: CollabScope | undefined,
  hasProject: boolean,
  hasThread: boolean,
): CollabScope {
  if (candidate === "thread") {
    return hasThread ? "thread" : hasProject ? "project" : "global";
  }
  if (candidate === "project") {
    return hasProject ? "project" : "global";
  }
  return "global";
}

function rolesFromList(
  result: CollabRoleListResult | CollabRoleProfile[] | null | undefined,
): CollabRoleProfile[] {
  if (Array.isArray(result)) {
    return result;
  }
  return result && Array.isArray(result.roles) ? result.roles : [];
}

function scopeIdFor(
  scope: CollabScope,
  projectId: string | null | undefined,
  threadId: string | null | undefined,
): string | null {
  if (scope === "project") {
    return projectId ?? null;
  }
  if (scope === "thread") {
    return threadId ?? null;
  }
  return null;
}

function scopeLabel(scope: CollabScope, t: (source: string) => string): string {
  switch (scope) {
    case "global":
      return t("Global Defaults");
    case "project":
      return t("Project");
    case "thread":
      return t("Current Thread");
  }
}

function effortOptionsFor(current: string): string[] {
  const options: string[] = [...EFFORT_OPTIONS];
  if (current.trim() !== "" && !options.includes(current)) {
    options.push(current);
  }
  return options;
}

function clampNumber(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) {
    return min;
  }
  return Math.min(max, Math.max(min, Math.round(value)));
}

type RoleCardProps = {
  role: CollabRoleProfile;
  scope: CollabScope;
  scopeId: string | null;
  projectId: string | null;
  threadId: string | null;
  providers: readonly ProviderSummary[];
  rpc?: Partial<CollaborationRpc> | null;
  onRoleUpdated: (role: CollabRoleProfile) => void;
  onRolesReplaced: (roles: CollabRoleProfile[]) => void;
  onRoleDeleted: (roleId: string) => void;
  onReload: () => Promise<void>;
  onPreview: (preview: CollabRolePreviewPromptResult) => void;
};

function RoleCard({
  role,
  scope,
  scopeId,
  projectId,
  threadId,
  providers,
  rpc,
  onRoleUpdated,
  onRolesReplaced,
  onRoleDeleted,
  onReload,
  onPreview,
}: RoleCardProps) {
  const t = useT();
  const [draft, setDraft] = useState<RoleDraft>(() => draftFromRole(role));
  const [customModel, setCustomModel] = useState(false);
  const [busy, setBusy] = useState<
    "save" | "reset" | "delete" | "preview" | null
  >(null);
  const [error, setError] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);

  useEffect(() => {
    setDraft(draftFromRole(role));
    setCustomModel(false);
  }, [role]);

  const currentProvider = useMemo(
    () => providers.find((provider) => provider.provider_id === draft.provider),
    [providers, draft.provider],
  );
  const providerModels = currentProvider?.models ?? [];
  const modelListed = providerModels.some(
    (model) => model.model_id === draft.model,
  );
  const showCustomModel = customModel || !modelListed;
  const providerKnown = providers.some(
    (provider) => provider.provider_id === draft.provider,
  );
  const effortOptions = effortOptionsFor(draft.reasoningEffort);
  const fieldPrefix = `collab-role-${role.role_id}`;

  const handleProviderChange = (providerId: string) => {
    const nextProvider = providers.find(
      (provider) => provider.provider_id === providerId,
    );
    const firstModel = nextProvider?.models[0];
    setDraft((previous) => ({
      ...previous,
      provider: providerId,
      model: firstModel?.model_id ?? "",
      reasoningEffort: firstModel?.default_reasoning_effort ?? "",
    }));
    setCustomModel(nextProvider ? nextProvider.models.length === 0 : true);
    setFeedback(null);
    setError(null);
  };

  const handleModelChange = (value: string) => {
    if (value === "__custom__") {
      setCustomModel(true);
      setFeedback(null);
      return;
    }
    const model = providerModels.find(
      (candidate) => candidate.model_id === value,
    );
    setCustomModel(false);
    setDraft((previous) => ({
      ...previous,
      model: value,
      reasoningEffort: model?.default_reasoning_effort ?? "",
    }));
    setFeedback(null);
    setError(null);
  };

  const saveRole = async () => {
    const upsert = rpc?.collabRoleUpsert;
    if (!upsert) {
      setError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    setBusy("save");
    setError(null);
    setFeedback(null);
    const input: CollabRoleUpsertInput = {
      scope_kind: scope,
      scope_id: scopeId,
      role_id: role.role_id,
      provider: draft.provider.trim() || null,
      model: draft.model.trim() || null,
      reasoning_effort: draft.reasoningEffort.trim() || null,
      permission_policy: draft.permissionPolicy,
      prefer_heterogeneous: draft.preferHeterogeneous,
      system_prompt: draft.systemPrompt,
    };
    if (!role.builtin) {
      input.display_name = draft.displayName.trim() || role.display_name;
    }
    try {
      const result = await upsert({ input });
      if (result?.role) {
        onRoleUpdated(result.role);
      } else {
        await onReload();
      }
      setFeedback(t("Role saved."));
    } catch (caught) {
      setError(failureOr(caught, t("Could not save role.")));
    } finally {
      setBusy(null);
    }
  };

  const resetRole = async () => {
    const reset = rpc?.collabRoleReset;
    if (!reset) {
      setError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    setBusy("reset");
    setError(null);
    setFeedback(null);
    try {
      const result = await reset({
        scope_kind: scope,
        scope_id: scopeId,
        role_id: role.role_id,
      });
      if (result && Array.isArray(result.roles)) {
        onRolesReplaced(result.roles);
      } else {
        await onReload();
      }
      setFeedback(
        role.builtin
          ? t("Role reset to default.")
          : t("Role override cleared."),
      );
    } catch (caught) {
      setError(failureOr(caught, t("Could not reset role.")));
    } finally {
      setBusy(null);
    }
  };

  const deleteRole = async () => {
    const remove = rpc?.collabRoleDelete;
    if (!remove) {
      setError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    setBusy("delete");
    setError(null);
    setFeedback(null);
    try {
      await remove({
        scope_kind: scope,
        scope_id: scopeId,
        role_id: role.role_id,
      });
      onRoleDeleted(role.role_id);
    } catch (caught) {
      setError(failureOr(caught, t("Could not delete role.")));
    } finally {
      setBusy(null);
    }
  };

  const previewPrompt = async () => {
    const preview = rpc?.collabRolePreviewPrompt;
    if (!preview) {
      setError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    setBusy("preview");
    setError(null);
    try {
      const result = await preview({
        project_id: scope === "global" ? null : projectId,
        thread_id: scope === "thread" ? threadId : null,
        role_id: role.role_id,
        system_prompt_override: draft.systemPrompt,
        permission_policy_override: draft.permissionPolicy,
      });
      if (result) {
        onPreview(result);
      } else {
        setError(t("Could not preview the effective prompt."));
      }
    } catch (caught) {
      setError(failureOr(caught, t("Could not preview the effective prompt.")));
    } finally {
      setBusy(null);
    }
  };

  const disabled = busy !== null;

  return (
    <li
      data-testid={`collab-role-${role.role_id}`}
      data-role-id={role.role_id}
      className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <AgentLogo
            providerId={draft.provider}
            className="size-4 shrink-0 text-foreground"
          />
          <div className="flex min-w-0 flex-col">
            <span className="truncate text-sm font-medium text-foreground">
              {role.display_name}
            </span>
            <span className="truncate text-[0.65rem] text-muted-foreground">
              {role.role_id} · {role.builtin ? t("Built-in") : t("Custom role")}
            </span>
          </div>
        </div>
        <span
          data-testid={`collab-role-inherited-${role.role_id}`}
          className="shrink-0 rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[0.6rem] text-muted-foreground"
        >
          {role.inherited_from}
        </span>
      </div>

      {role.can_delegate || role.max_child_depth > 0 ? (
        <div className="flex flex-wrap items-center gap-1.5">
          {role.can_delegate ? (
            <span
              data-testid={`collab-role-delegate-${role.role_id}`}
              className="rounded-full border border-accent/30 bg-accent/15 px-1.5 py-0.5 text-[0.6rem] font-medium text-accent"
              title={t("This role may delegate work to child runs.")}
            >
              {t("Can delegate")}
            </span>
          ) : null}
          {role.max_child_depth > 0 ? (
            <span
              data-testid={`collab-role-depth-${role.role_id}`}
              className="rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[0.6rem] text-muted-foreground"
              title={t(
                "Maximum delegation depth before child delegation stops.",
              )}
            >
              {t("Max depth {depth}", { depth: role.max_child_depth })}
            </span>
          ) : null}
        </div>
      ) : null}

      {role.role_id === "orchestrator" ? (
        <p
          data-testid="collab-role-orchestrator-note"
          className="rounded-md border border-border bg-surface-raised px-2 py-1.5 text-[0.65rem] leading-relaxed text-muted-foreground"
        >
          {t(
            "Workflow orchestrator that decomposes goals and delegates across specialized child roles within the same thread.",
          )}
        </p>
      ) : null}

      {!role.builtin ? (
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor={`${fieldPrefix}-display-name`}
            className="text-xs font-medium text-muted-foreground"
          >
            {t("Display name")}
          </label>
          <Input
            id={`${fieldPrefix}-display-name`}
            value={draft.displayName}
            disabled={disabled}
            onChange={(event) => {
              const value = event.target.value;
              setDraft((previous) => ({ ...previous, displayName: value }));
            }}
          />
        </div>
      ) : null}

      <div className="grid grid-cols-2 gap-2">
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor={`${fieldPrefix}-provider`}
            className="text-xs font-medium text-muted-foreground"
          >
            {t("Provider")}
          </label>
          <select
            id={`${fieldPrefix}-provider`}
            className={SELECT_CLASS}
            value={draft.provider}
            disabled={disabled}
            onChange={(event) => handleProviderChange(event.target.value)}
          >
            {providers.map((provider) => (
              <option key={provider.provider_id} value={provider.provider_id}>
                {providerLabel(provider)}
              </option>
            ))}
            {!providerKnown && draft.provider ? (
              <option value={draft.provider}>
                {providerFallbackName(draft.provider)}
              </option>
            ) : null}
          </select>
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor={`${fieldPrefix}-model`}
            className="text-xs font-medium text-muted-foreground"
          >
            {t("Model")}
          </label>
          <select
            id={`${fieldPrefix}-model`}
            className={SELECT_CLASS}
            value={showCustomModel ? "__custom__" : draft.model}
            disabled={disabled}
            onChange={(event) => handleModelChange(event.target.value)}
          >
            {providerModels.map((model) => (
              <option key={model.model_id} value={model.model_id}>
                {model.display_name.trim() || model.model_id}
              </option>
            ))}
            <option value="__custom__">{t("Custom model…")}</option>
          </select>
          {showCustomModel ? (
            <Input
              aria-label={t("Custom model")}
              placeholder={t("Enter a model id")}
              value={draft.model}
              disabled={disabled}
              onChange={(event) => {
                const value = event.target.value;
                setCustomModel(true);
                setDraft((previous) => ({ ...previous, model: value }));
              }}
            />
          ) : null}
        </div>
      </div>

      <div className="grid grid-cols-2 gap-2">
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor={`${fieldPrefix}-effort`}
            className="text-xs font-medium text-muted-foreground"
          >
            {t("Reasoning effort")}
          </label>
          <select
            id={`${fieldPrefix}-effort`}
            className={SELECT_CLASS}
            value={draft.reasoningEffort}
            disabled={disabled}
            onChange={(event) => {
              const value = event.target.value;
              setDraft((previous) => ({
                ...previous,
                reasoningEffort: value,
              }));
            }}
          >
            <option value="">{t("Model default")}</option>
            {effortOptions.map((effort) => (
              <option key={effort} value={effort}>
                {effort}
              </option>
            ))}
          </select>
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor={`${fieldPrefix}-policy`}
            className="text-xs font-medium text-muted-foreground"
          >
            {t("Permission policy")}
          </label>
          <select
            id={`${fieldPrefix}-policy`}
            className={SELECT_CLASS}
            value={draft.permissionPolicy}
            disabled={disabled}
            onChange={(event) => {
              const value = normalizePolicy(
                event.target.value as CollabPermissionPolicy,
              );
              setDraft((previous) => ({
                ...previous,
                permissionPolicy: value,
              }));
            }}
          >
            {PERMISSION_POLICIES.map((policy) => (
              <option key={policy} value={policy}>
                {policy}
              </option>
            ))}
          </select>
        </div>
      </div>

      <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface-raised px-2 py-1.5">
        <div className="flex min-w-0 flex-col">
          <span className="text-xs font-medium text-foreground">
            {t("prefer_heterogeneous")}
          </span>
          <span className="text-[0.65rem] text-muted-foreground">
            {t(
              "Prefer a different provider from the lead session and the implementer.",
            )}
          </span>
        </div>
        <button
          id={`${fieldPrefix}-heterogeneous`}
          type="button"
          role="switch"
          aria-checked={draft.preferHeterogeneous}
          aria-label={t("prefer_heterogeneous")}
          disabled={disabled}
          onClick={() =>
            setDraft((previous) => ({
              ...previous,
              preferHeterogeneous: !previous.preferHeterogeneous,
            }))
          }
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            draft.preferHeterogeneous
              ? "border-accent bg-accent"
              : "border-border bg-surface-muted",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-3.5 rounded-full shadow-sm transition-transform",
              draft.preferHeterogeneous
                ? "translate-x-4 bg-accent-foreground"
                : "translate-x-0.5 bg-surface-raised",
            )}
          />
        </button>
      </div>

      <div className="flex flex-col gap-1">
        <label
          htmlFor={`${fieldPrefix}-prompt`}
          className="text-xs font-medium text-muted-foreground"
        >
          {t("System prompt")}
        </label>
        <textarea
          id={`${fieldPrefix}-prompt`}
          className={TEXTAREA_CLASS}
          value={draft.systemPrompt}
          disabled={disabled}
          onChange={(event) => {
            const value = event.target.value;
            setDraft((previous) => ({ ...previous, systemPrompt: value }));
          }}
        />
        <p className="flex flex-wrap gap-x-3 gap-y-0.5 text-[0.65rem] text-muted-foreground">
          <span data-testid={`collab-role-inherited-from-${role.role_id}`}>
            {`inherited_from: ${role.inherited_from}`}
          </span>
          <span data-testid={`collab-role-prompt-source-${role.role_id}`}>
            {`prompt_source: ${role.prompt_source}`}
          </span>
        </p>
        <p className="text-[0.65rem] text-muted-foreground">
          {t(
            "Host guardrails are immutable and always prepended ahead of this prompt; Settings cannot override them.",
          )}
        </p>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" disabled={disabled} onClick={() => void saveRole()}>
          {t("Save")}
        </Button>
        <Button
          size="sm"
          variant="secondary"
          disabled={disabled}
          onClick={() => void resetRole()}
        >
          {t("Reset")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={disabled}
          onClick={() => void previewPrompt()}
        >
          {t("Preview effective prompt")}
        </Button>
        {!role.builtin ? (
          <Button
            size="sm"
            variant="ghost"
            className="text-danger hover:bg-danger-surface hover:text-danger"
            disabled={disabled}
            onClick={() => void deleteRole()}
          >
            {t("Delete")}
          </Button>
        ) : null}
        {feedback ? (
          <span className="text-[0.65rem] text-success" role="status">
            {feedback}
          </span>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
    </li>
  );
}

type CreateDraft = {
  roleId: string;
  displayName: string;
  provider: string;
  model: string;
  reasoningEffort: string;
  permissionPolicy: CollabPermissionPolicy;
  systemPrompt: string;
};

function createDraftFor(providers: readonly ProviderSummary[]): CreateDraft {
  const firstProvider = providers[0];
  const firstModel = firstProvider?.models[0];
  return {
    roleId: "",
    displayName: "",
    provider: firstProvider?.provider_id ?? "",
    model: firstModel?.model_id ?? "",
    reasoningEffort: firstModel?.default_reasoning_effort ?? "",
    permissionPolicy: "read_only",
    systemPrompt: "",
  };
}

function PolicySection({
  threadId,
  policy,
  rpc,
  onPolicyUpdated,
}: {
  threadId: string;
  policy: CollabPolicy | null | undefined;
  rpc?: Partial<CollaborationRpc> | null;
  onPolicyUpdated?: (threadId: string, policy: CollabPolicy) => void;
}) {
  const t = useT();
  const base = policy ?? DEFAULT_POLICY;
  const [maxConcurrency, setMaxConcurrency] = useState(base.max_concurrency);
  const [autoMergeIfClean, setAutoMergeIfClean] = useState(
    base.auto_merge_if_clean,
  );
  const [autoFeedbackToLead, setAutoFeedbackToLead] = useState(
    base.auto_feedback_to_lead ?? true,
  );
  const [reviewRoundsLimit, setReviewRoundsLimit] = useState(
    base.review_rounds_limit,
  );
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setMaxConcurrency(base.max_concurrency);
    setAutoMergeIfClean(base.auto_merge_if_clean);
    setAutoFeedbackToLead(base.auto_feedback_to_lead ?? true);
    setReviewRoundsLimit(base.review_rounds_limit);
  }, [
    base.max_concurrency,
    base.auto_merge_if_clean,
    base.auto_feedback_to_lead,
    base.review_rounds_limit,
  ]);

  const savePolicy = async () => {
    const update = rpc?.collabPolicyUpdate;
    if (!update) {
      setError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    const maxConcurrencyValue = clampNumber(maxConcurrency, 1, 16);
    const reviewRoundsLimitValue = clampNumber(reviewRoundsLimit, 1, 10);
    setBusy(true);
    setError(null);
    setFeedback(null);
    try {
      const result = await update({
        thread_id: threadId,
        max_concurrency: maxConcurrencyValue,
        auto_merge_if_clean: autoMergeIfClean,
        review_rounds_limit: reviewRoundsLimitValue,
        auto_feedback_to_lead: autoFeedbackToLead,
      });
      const next: CollabPolicy = result?.policy ?? {
        ...base,
        max_concurrency: maxConcurrencyValue,
        auto_merge_if_clean: autoMergeIfClean,
        review_rounds_limit: reviewRoundsLimitValue,
        auto_feedback_to_lead: autoFeedbackToLead,
      };
      setMaxConcurrency(next.max_concurrency);
      setAutoMergeIfClean(next.auto_merge_if_clean);
      setAutoFeedbackToLead(next.auto_feedback_to_lead ?? true);
      setReviewRoundsLimit(next.review_rounds_limit);
      onPolicyUpdated?.(threadId, next);
      setFeedback(t("Collaboration policy saved."));
    } catch (caught) {
      setError(failureOr(caught, t("Could not save collaboration policy.")));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      data-testid="collab-policy-section"
      className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3"
    >
      <div className="flex flex-col gap-1">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("Current thread policy")}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t(
            "Concurrency, automatic merge and review round limits for this conversation.",
          )}
        </p>
      </div>
      <div className="grid grid-cols-2 gap-2">
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor="collab-policy-max-concurrency"
            className="text-xs font-medium text-muted-foreground"
          >
            max_concurrency
          </label>
          <Input
            id="collab-policy-max-concurrency"
            type="number"
            min={1}
            max={16}
            value={maxConcurrency}
            disabled={busy}
            onChange={(event) => {
              const value = Number(event.target.value);
              setMaxConcurrency(Number.isFinite(value) ? value : 1);
            }}
          />
          <span className="text-[0.65rem] text-muted-foreground">
            {t("1 to 16 concurrent child runs.")}
          </span>
        </div>
        <div className="flex min-w-0 flex-col gap-1">
          <label
            htmlFor="collab-policy-review-rounds"
            className="text-xs font-medium text-muted-foreground"
          >
            review_rounds_limit
          </label>
          <Input
            id="collab-policy-review-rounds"
            type="number"
            min={1}
            max={10}
            value={reviewRoundsLimit}
            disabled={busy}
            onChange={(event) => {
              const value = Number(event.target.value);
              setReviewRoundsLimit(Number.isFinite(value) ? value : 1);
            }}
          />
          <span className="text-[0.65rem] text-muted-foreground">
            {t("Used {used} of {limit} rounds.", {
              used: base.review_rounds_used,
              limit: reviewRoundsLimit,
            })}
          </span>
        </div>
      </div>
      <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface-raised px-2 py-1.5">
        <div className="flex min-w-0 flex-col">
          <span className="text-xs font-medium text-foreground">
            auto_merge_if_clean
          </span>
          <span className="text-[0.65rem] text-muted-foreground">
            {t(
              "Allow lead agent (collab_merge_worktree) to merge clean isolated worktrees without asking first (still creates a checkpoint; conflicts always pause).",
            )}
          </span>
        </div>
        <button
          id="collab-policy-auto-merge"
          type="button"
          role="switch"
          aria-checked={autoMergeIfClean}
          aria-label="auto_merge_if_clean"
          disabled={busy}
          onClick={() => setAutoMergeIfClean((value) => !value)}
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            autoMergeIfClean
              ? "border-accent bg-accent"
              : "border-border bg-surface-muted",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-3.5 rounded-full shadow-sm transition-transform",
              autoMergeIfClean
                ? "translate-x-4 bg-accent-foreground"
                : "translate-x-0.5 bg-surface-raised",
            )}
          />
        </button>
      </div>
      <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface-raised px-2 py-1.5">
        <div className="flex min-w-0 flex-col">
          <span className="text-xs font-medium text-foreground">
            {t("Auto-feedback results to lead session")}
          </span>
          <span className="text-[0.65rem] text-muted-foreground">
            {t(
              "Automatically return completed child run results to the main session and continue processing.",
            )}
          </span>
        </div>
        <button
          id="collab-policy-auto-feedback"
          type="button"
          role="switch"
          aria-checked={autoFeedbackToLead}
          aria-label="auto_feedback_to_lead"
          disabled={busy}
          onClick={() => setAutoFeedbackToLead((value) => !value)}
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
            autoFeedbackToLead
              ? "border-accent bg-accent"
              : "border-border bg-surface-muted",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-3.5 rounded-full shadow-sm transition-transform",
              autoFeedbackToLead
                ? "translate-x-4 bg-accent-foreground"
                : "translate-x-0.5 bg-surface-raised",
            )}
          />
        </button>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" disabled={busy} onClick={() => void savePolicy()}>
          {t("Save policy")}
        </Button>
        {feedback ? (
          <span className="text-[0.65rem] text-success" role="status">
            {feedback}
          </span>
        ) : null}
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
    </section>
  );
}

/**
 * Settings → Collaboration. Edits effective role profiles across the global,
 * project and thread precedence layers, previews the three-section composed
 * prompt, manages custom roles and tunes the current thread's collab policy.
 */
export function CollaborationSettingsPanel({
  rpc,
  availableProviders = [],
  projectId = null,
  threadId = null,
  policy = null,
  initialScope,
  onPolicyUpdated,
}: CollaborationSettingsPanelProps) {
  const t = useT();
  const providers = availableProviders;
  const hasProject = Boolean(projectId);
  const hasThread = Boolean(threadId);
  const availableScopes = useMemo<CollabScope[]>(() => {
    const scopes: CollabScope[] = ["global"];
    if (hasProject) {
      scopes.push("project");
    }
    if (hasThread) {
      scopes.push("thread");
    }
    return scopes;
  }, [hasProject, hasThread]);
  const [scope, setScope] = useState<CollabScope>(() =>
    resolveScope(initialScope, hasProject, hasThread),
  );
  useEffect(() => {
    if (initialScope !== undefined) {
      setScope(resolveScope(initialScope, hasProject, hasThread));
    }
  }, [initialScope, hasProject, hasThread]);
  const activeScope = availableScopes.includes(scope) ? scope : "global";
  const scopeId = scopeIdFor(activeScope, projectId, threadId);

  const [roles, setRoles] = useState<CollabRoleProfile[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const sequence = useRef(0);
  const [createOpen, setCreateOpen] = useState(false);
  const [createDraft, setCreateDraft] = useState<CreateDraft>(() =>
    createDraftFor(providers),
  );
  const [createBusy, setCreateBusy] = useState(false);
  const [createError, setCreateError] = useState<string | null>(null);
  const [preview, setPreview] = useState<CollabRolePreviewPromptResult | null>(
    null,
  );

  const roleList = rpc?.collabRoleList;
  const reloadRoles = useCallback(async () => {
    if (!roleList) {
      setRoles([]);
      setLoading(false);
      return;
    }
    sequence.current += 1;
    const current = sequence.current;
    setLoading(true);
    setLoadError(null);
    try {
      const params: CollabRoleListParams =
        activeScope === "global"
          ? {}
          : activeScope === "project"
            ? { project_id: projectId ?? null }
            : { project_id: projectId ?? null, thread_id: threadId ?? null };
      const result = await roleList(params);
      if (sequence.current !== current) {
        return;
      }
      setRoles(rolesFromList(result));
    } catch (caught) {
      if (sequence.current !== current) {
        return;
      }
      setLoadError(failureOr(caught, t("Could not load collaboration roles.")));
    } finally {
      if (sequence.current === current) {
        setLoading(false);
      }
    }
  }, [roleList, activeScope, projectId, threadId, t]);

  useEffect(() => {
    void reloadRoles();
    return () => {
      sequence.current += 1;
    };
  }, [reloadRoles]);

  const replaceRoles = useCallback((next: CollabRoleProfile[]) => {
    sequence.current += 1;
    setRoles(next);
  }, []);

  const upsertRole = useCallback((role: CollabRoleProfile) => {
    setRoles((previous) =>
      previous.some((candidate) => candidate.role_id === role.role_id)
        ? previous.map((candidate) =>
            candidate.role_id === role.role_id ? role : candidate,
          )
        : [...previous, role],
    );
  }, []);

  const removeRole = useCallback((roleId: string) => {
    setRoles((previous) => previous.filter((role) => role.role_id !== roleId));
  }, []);

  const openCreateDialog = () => {
    setCreateDraft(createDraftFor(providers));
    setCreateError(null);
    setCreateOpen(true);
  };

  const submitCreateRole = async () => {
    const upsert = rpc?.collabRoleUpsert;
    if (!upsert) {
      setCreateError(t("Collaboration settings are unavailable on this host."));
      return;
    }
    const roleId = createDraft.roleId.trim();
    if (!/^[a-z0-9_-]{2,32}$/.test(roleId)) {
      setCreateError(
        t("role_id must be 2 to 32 characters matching [a-z0-9_-]."),
      );
      return;
    }
    setCreateBusy(true);
    setCreateError(null);
    try {
      const input: CollabRoleUpsertInput = {
        scope_kind: activeScope,
        scope_id: scopeId,
        role_id: roleId,
        display_name: createDraft.displayName.trim() || roleId,
        provider: createDraft.provider.trim() || null,
        model: createDraft.model.trim() || null,
        reasoning_effort: createDraft.reasoningEffort.trim() || null,
        permission_policy: createDraft.permissionPolicy,
        prefer_heterogeneous: false,
        system_prompt: createDraft.systemPrompt,
      };
      const result = await upsert({ input });
      if (result?.role) {
        upsertRole(result.role);
      } else {
        await reloadRoles();
      }
      setCreateOpen(false);
    } catch (caught) {
      setCreateError(failureOr(caught, t("Could not create role.")));
    } finally {
      setCreateBusy(false);
    }
  };

  const createProvider = providers.find(
    (provider) => provider.provider_id === createDraft.provider,
  );
  const createProviderModels = createProvider?.models ?? [];
  const createEfforts = effortOptionsFor(createDraft.reasoningEffort);

  if (!rpc || !roleList) {
    return (
      <div
        role="status"
        data-testid="collaboration-settings"
        className="flex flex-col items-center justify-center gap-2 rounded-card border border-dashed border-border-strong bg-surface/50 px-5 py-10 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 grid size-10 place-items-center rounded-xl border border-border bg-surface-muted text-muted-foreground"
        >
          <Users className="size-5" />
        </div>
        <h3 className="text-xs font-semibold text-foreground">
          {t("Collaboration settings unavailable")}
        </h3>
        <p className="max-w-[380px] text-2xs leading-relaxed text-muted-foreground">
          {t("Collaboration settings are unavailable on this host version.")}
        </p>
      </div>
    );
  }

  return (
    <div
      data-testid="collaboration-settings"
      data-collab-scope={activeScope}
      className="flex flex-col gap-5"
    >
      <section className="flex flex-col gap-3">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
              {t("Collaboration roles")}
            </h3>
            <p className="text-xs text-muted-foreground">
              {t(
                "Role models, prompts and permissions resolved across precedence layers.",
              )}
            </p>
          </div>
          <Button size="sm" variant="outline" onClick={openCreateDialog}>
            {t("+ Custom role")}
          </Button>
        </div>
        <fieldset
          aria-label={t("Role scope")}
          className="m-0 flex flex-wrap gap-1 rounded-md border border-border bg-surface p-1"
        >
          {availableScopes.map((candidate) => {
            const selected = activeScope === candidate;
            return (
              <button
                key={candidate}
                type="button"
                aria-pressed={selected}
                onClick={() => setScope(candidate)}
                className={cn(
                  "cursor-pointer rounded-sm px-2.5 py-1 text-xs font-medium transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  selected
                    ? "bg-surface-raised text-foreground shadow-sm"
                    : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
                )}
              >
                {scopeLabel(candidate, t)}
              </button>
            );
          })}
        </fieldset>
        <p
          data-testid="collab-inheritance-chain"
          className="font-mono text-[0.65rem] text-muted-foreground"
        >
          {"builtin <- global <- project <- thread"}
        </p>
      </section>

      {loading ? (
        <div className="flex flex-col gap-2" aria-busy="true">
          <span className="sr-only">{t("Loading collaboration roles…")}</span>
          <Skeleton className="h-[170px] rounded-md border border-border bg-surface-muted" />
          <Skeleton className="h-[170px] rounded-md border border-border bg-surface-muted" />
        </div>
      ) : loadError ? (
        <p role="alert" className="text-xs text-danger">
          {loadError}
        </p>
      ) : roles.length === 0 ? (
        <p className="text-xs text-muted-foreground">
          {t("No collaboration roles are available at this scope.")}
        </p>
      ) : (
        <ul
          aria-label={t("Collaboration roles")}
          className="flex flex-col gap-2"
        >
          {roles.map((role) => (
            <RoleCard
              key={role.role_id}
              role={role}
              scope={activeScope}
              scopeId={scopeId}
              projectId={projectId}
              threadId={threadId}
              providers={providers}
              rpc={rpc}
              onRoleUpdated={upsertRole}
              onRolesReplaced={replaceRoles}
              onRoleDeleted={removeRole}
              onReload={reloadRoles}
              onPreview={setPreview}
            />
          ))}
        </ul>
      )}

      {activeScope === "thread" && threadId ? (
        <PolicySection
          key={threadId}
          threadId={threadId}
          policy={policy}
          rpc={rpc}
          onPolicyUpdated={onPolicyUpdated}
        />
      ) : null}

      <Dialog
        open={createOpen}
        onOpenChange={(next) => {
          if (!createBusy) {
            setCreateOpen(next);
          }
        }}
        title={t("New custom role")}
        description={t(
          "Create a role profile at the selected collaboration scope.",
        )}
        className="w-[min(560px,94vw)] max-w-none"
      >
        <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto">
          <div className="grid grid-cols-2 gap-2">
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-role-id"
                className="text-xs font-medium text-muted-foreground"
              >
                role_id
              </label>
              <Input
                id="collab-create-role-id"
                value={createDraft.roleId}
                disabled={createBusy}
                onChange={(event) => {
                  const value = event.target.value;
                  setCreateDraft((previous) => ({
                    ...previous,
                    roleId: value,
                  }));
                }}
              />
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-display-name"
                className="text-xs font-medium text-muted-foreground"
              >
                display_name
              </label>
              <Input
                id="collab-create-display-name"
                value={createDraft.displayName}
                disabled={createBusy}
                onChange={(event) => {
                  const value = event.target.value;
                  setCreateDraft((previous) => ({
                    ...previous,
                    displayName: value,
                  }));
                }}
              />
            </div>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-provider"
                className="text-xs font-medium text-muted-foreground"
              >
                provider
              </label>
              <div className="flex items-center gap-2">
                <AgentLogo
                  providerId={createDraft.provider}
                  className="size-4 shrink-0 text-foreground"
                />
                <select
                  id="collab-create-provider"
                  className={SELECT_CLASS}
                  value={createDraft.provider}
                  disabled={createBusy}
                  onChange={(event) => {
                    const providerId = event.target.value;
                    const provider = providers.find(
                      (candidate) => candidate.provider_id === providerId,
                    );
                    const firstModel = provider?.models[0];
                    setCreateDraft((previous) => ({
                      ...previous,
                      provider: providerId,
                      model: firstModel?.model_id ?? "",
                      reasoningEffort:
                        firstModel?.default_reasoning_effort ?? "",
                    }));
                  }}
                >
                  {providers.map((provider) => (
                    <option
                      key={provider.provider_id}
                      value={provider.provider_id}
                    >
                      {providerLabel(provider)}
                    </option>
                  ))}
                  {providers.length === 0 ? (
                    <option value={createDraft.provider}>
                      {providerFallbackName(createDraft.provider)}
                    </option>
                  ) : null}
                </select>
              </div>
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-model"
                className="text-xs font-medium text-muted-foreground"
              >
                model
              </label>
              <Input
                id="collab-create-model"
                list="collab-create-model-options"
                value={createDraft.model}
                disabled={createBusy}
                onChange={(event) => {
                  const value = event.target.value;
                  setCreateDraft((previous) => ({
                    ...previous,
                    model: value,
                  }));
                }}
              />
              <datalist id="collab-create-model-options">
                {createProviderModels.map((model) => (
                  <option key={model.model_id} value={model.model_id} />
                ))}
              </datalist>
            </div>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-effort"
                className="text-xs font-medium text-muted-foreground"
              >
                reasoning_effort
              </label>
              <select
                id="collab-create-effort"
                className={SELECT_CLASS}
                value={createDraft.reasoningEffort}
                disabled={createBusy}
                onChange={(event) => {
                  const value = event.target.value;
                  setCreateDraft((previous) => ({
                    ...previous,
                    reasoningEffort: value,
                  }));
                }}
              >
                <option value="">{t("Model default")}</option>
                {createEfforts.map((effort) => (
                  <option key={effort} value={effort}>
                    {effort}
                  </option>
                ))}
              </select>
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="collab-create-policy"
                className="text-xs font-medium text-muted-foreground"
              >
                permission_policy
              </label>
              <select
                id="collab-create-policy"
                className={SELECT_CLASS}
                value={createDraft.permissionPolicy}
                disabled={createBusy}
                onChange={(event) => {
                  const value = normalizePolicy(
                    event.target.value as CollabPermissionPolicy,
                  );
                  setCreateDraft((previous) => ({
                    ...previous,
                    permissionPolicy: value,
                  }));
                }}
              >
                {PERMISSION_POLICIES.map((option) => (
                  <option key={option} value={option}>
                    {option}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="flex min-w-0 flex-col gap-1">
            <label
              htmlFor="collab-create-system-prompt"
              className="text-xs font-medium text-muted-foreground"
            >
              system_prompt
            </label>
            <textarea
              id="collab-create-system-prompt"
              className={TEXTAREA_CLASS}
              value={createDraft.systemPrompt}
              disabled={createBusy}
              onChange={(event) => {
                const value = event.target.value;
                setCreateDraft((previous) => ({
                  ...previous,
                  systemPrompt: value,
                }));
              }}
            />
          </div>
          {createError ? (
            <p role="alert" className="text-xs text-danger">
              {createError}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button
              size="sm"
              variant="ghost"
              disabled={createBusy}
              onClick={() => setCreateOpen(false)}
            >
              {t("Cancel")}
            </Button>
            <Button
              size="sm"
              disabled={createBusy}
              onClick={() => void submitCreateRole()}
            >
              {t("Create role")}
            </Button>
          </div>
        </div>
      </Dialog>

      <Dialog
        open={preview !== null}
        onOpenChange={(next) => {
          if (!next) {
            setPreview(null);
          }
        }}
        title={t("Effective prompt preview")}
        description={
          preview ? `${preview.role_id} · ${preview.prompt_source}` : undefined
        }
        className="w-[min(760px,94vw)] max-w-none"
      >
        {preview ? (
          <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto">
            <div className="flex flex-col gap-1">
              <span className="text-xs font-medium text-muted-foreground">
                {t("Host guardrails")}
              </span>
              <pre className="overflow-x-auto rounded-md border border-border bg-surface p-2 text-[0.65rem] leading-relaxed whitespace-pre-wrap text-foreground">
                {preview.host_guardrails}
              </pre>
            </div>
            <div className="flex flex-col gap-1">
              <span className="text-xs font-medium text-muted-foreground">
                {t("Effective role prompt")}
              </span>
              <pre className="overflow-x-auto rounded-md border border-border bg-surface p-2 text-[0.65rem] leading-relaxed whitespace-pre-wrap text-foreground">
                {preview.effective_role_prompt}
              </pre>
            </div>
            <div className="flex flex-col gap-1">
              <span className="text-xs font-medium text-muted-foreground">
                {t("Composed prompt")}
              </span>
              <pre
                data-testid="collab-composed-prompt"
                className="overflow-x-auto rounded-md border border-border bg-surface p-2 text-[0.65rem] leading-relaxed whitespace-pre-wrap text-foreground"
              >
                {preview.composed_prompt}
              </pre>
            </div>
            <div className="flex justify-end">
              <Button
                size="sm"
                variant="secondary"
                onClick={() => setPreview(null)}
              >
                {t("Close")}
              </Button>
            </div>
          </div>
        ) : null}
      </Dialog>
    </div>
  );
}
