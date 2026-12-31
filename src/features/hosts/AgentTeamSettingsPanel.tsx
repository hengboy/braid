import type {
  AgentTeamAgentPreviewPromptParams,
  AgentTeamAgentPreviewPromptResult,
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookGateKind,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
  ProviderSummary,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useMemo, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  playbookLocalizedDescription,
  playbookLocalizedDisplayName,
  playbookStageDisplayTitle,
} from "../thread/playbooks";

/** Client contract used by Settings → Agent Team. */
export type AgentTeamSettingsClient = {
  listAgents: () => Promise<AgentTeamAgentProfile[]>;
  listPlaybooks: () => Promise<AgentTeamPlaybookDefinition[]>;
  upsertAgent: (
    input: AgentTeamAgentUpsertInput,
  ) => Promise<AgentTeamAgentProfile>;
  resetAgent: (agentId?: string) => Promise<AgentTeamAgentProfile[]>;
  updatePolicy: (
    params: AgentTeamPolicyUpdateParams,
  ) => Promise<AgentTeamPolicy>;
  /** @deprecated Custom Team Agents are no longer supported. */
  deleteAgent?: (agentId: string) => Promise<void>;
  /** @deprecated Prompt preview is no longer supported. */
  previewAgentPrompt?: (
    params: AgentTeamAgentPreviewPromptParams,
  ) => Promise<AgentTeamAgentPreviewPromptResult>;
};

export type AgentTeamSettingsPanelProps = {
  client: AgentTeamSettingsClient;
  availableProviders?: readonly ProviderSummary[];
  initialPolicy?: AgentTeamPolicy | null;
  /** Optional tab requested by a deep link: agents/roles/team-agents, policy or playbooks/workflow. */
  initialTab?: string | null;
};

type SettingsTab = "roles" | "policy" | "workflow";

const BUILTIN_ROLE_IDS = [
  "orchestrator",
  "scout",
  "implementer",
  "reviewer",
] as const;

type BuiltinRoleId = (typeof BUILTIN_ROLE_IDS)[number];

const BUILTIN_WORKFLOW_ID = "orchestrator-delivery";

const BUILTIN_WORKFLOW_STEPS = [
  "1. Parallel research",
  "2. Plan confirm (human gate)",
  "3. Parallel implement",
  "4. Heterogeneous review ↔ auto rework",
  "5. Automatic delivery",
] as const;

const DEFAULT_POLICY: AgentTeamPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: true,
  review_rounds_limit: 2,
  auto_feedback_to_lead: true,
};

const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"] as const;

const COMMON_PROVIDERS = [
  "claude",
  "codex",
  "opencode",
  "antigravity",
] as const;

const SELECT_CLASS =
  "h-8 w-full rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

type RoleDraft = {
  provider: string;
  model: string;
  reasoning_effort: string;
  prefer_heterogeneous: boolean;
};

type RoleEditor = { agent: AgentTeamAgentProfile; draft: RoleDraft } | null;

function isBuiltinRoleId(agentId: string): agentId is BuiltinRoleId {
  return (BUILTIN_ROLE_IDS as readonly string[]).includes(agentId);
}

function normalizeTab(raw: string | null | undefined): SettingsTab {
  switch (raw) {
    case "policy":
      return "policy";
    case "playbooks":
    case "workflow":
      return "workflow";
    default:
      return "roles";
  }
}

function errorText(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.trim().length > 0) {
    return error.message;
  }
  if (typeof error === "string" && error.trim().length > 0) {
    return error;
  }
  return fallback;
}

function draftFromAgent(agent: AgentTeamAgentProfile): RoleDraft {
  return {
    provider: agent.provider ?? "",
    model: agent.model ?? "",
    reasoning_effort: agent.reasoning_effort ?? "",
    prefer_heterogeneous: agent.prefer_heterogeneous,
  };
}

function roleDescription(agentId: string): string {
  switch (agentId) {
    case "orchestrator":
      return "Leader · orchestration & decisions";
    case "scout":
      return "Research · read-only parallel";
    case "implementer":
      return "Implement · isolated worktree";
    case "reviewer":
      return "Review · heterogeneous first";
    default:
      return "";
  }
}

function providerDisplayName(providerId: string): string {
  switch (providerId.toLowerCase()) {
    case "claude":
      return "Claude";
    case "codex":
      return "Codex";
    case "opencode":
      return "OpenCode";
    case "antigravity":
      return "Antigravity";
    default:
      return providerId;
  }
}

function capitalize(value: string): string {
  return value.length > 0
    ? `${value.charAt(0).toUpperCase()}${value.slice(1)}`
    : value;
}

type EffortMetadata = { supported: string[]; defaultEffort: string };

function resolveEffortMetadata(
  providers: readonly ProviderSummary[],
  providerId: string,
  modelId: string,
): EffortMetadata | null {
  const provider = providers.find(
    (candidate) => candidate.provider_id === providerId.trim(),
  );
  if (!provider) {
    return null;
  }
  const descriptor = provider.models.find(
    (model) => model.model_id === modelId.trim(),
  );
  if (!descriptor) {
    return null;
  }
  if (provider.capabilities.supports_reasoning_effort === false) {
    return { supported: [], defaultEffort: "" };
  }
  const supported = descriptor.reasoning_efforts
    .map((effort) => effort.trim())
    .filter((effort) => effort.length > 0);
  const rawDefault = descriptor.default_reasoning_effort?.trim() ?? "";
  const defaultEffort =
    rawDefault === ""
      ? ""
      : (supported.find(
          (effort) => effort.toLowerCase() === rawDefault.toLowerCase(),
        ) ?? "");
  return { supported, defaultEffort };
}

function matchSupportedEffort(
  metadata: EffortMetadata,
  value: string,
): string | null {
  const trimmed = value.trim();
  if (trimmed === "") {
    return null;
  }
  const lowered = trimmed.toLowerCase();
  return (
    metadata.supported.find((effort) => effort.toLowerCase() === lowered) ??
    null
  );
}

function normalizeReasoningEffort(
  providers: readonly ProviderSummary[],
  providerId: string,
  modelId: string,
  current: string,
): string {
  const metadata = resolveEffortMetadata(providers, providerId, modelId);
  if (!metadata) {
    return current;
  }
  return matchSupportedEffort(metadata, current) ?? metadata.defaultEffort;
}

function gateLabel(gate: AgentTeamPlaybookGateKind): string {
  switch (gate) {
    case "automatic":
      return "Automatic";
    case "human_confirm":
      return "Human confirmation";
    case "human_merge":
      return "Human merge";
    default:
      return gate;
  }
}

function Switch({
  checked,
  label,
  onChange,
  disabled,
}: {
  checked: boolean;
  label: string;
  onChange: (next: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
        checked ? "border-accent bg-accent" : "border-border bg-surface-muted",
        disabled && "cursor-not-allowed opacity-45",
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "inline-block size-3.5 rounded-full shadow-sm transition-transform",
          checked
            ? "translate-x-4 bg-accent-foreground"
            : "translate-x-0.5 bg-surface-raised",
        )}
      />
    </button>
  );
}

/**
 * Settings → Agent Team. Model routing for the 4 built-in Agent Team roles,
 * collaboration policy and the built-in automatic workflow; no plugin runtime
 * is involved.
 */
export function AgentTeamSettingsPanel({
  client,
  availableProviders = [],
  initialPolicy = null,
  initialTab = null,
}: AgentTeamSettingsPanelProps) {
  const t = useT();
  const [tab, setTab] = useState<SettingsTab>(() => normalizeTab(initialTab));
  const [agents, setAgents] = useState<AgentTeamAgentProfile[]>([]);
  const [playbooks, setPlaybooks] = useState<AgentTeamPlaybookDefinition[]>([]);
  const [policy, setPolicy] = useState<AgentTeamPolicy>(
    initialPolicy ?? DEFAULT_POLICY,
  );
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [editor, setEditor] = useState<RoleEditor>(null);

  useEffect(() => {
    setTab(normalizeTab(initialTab));
  }, [initialTab]);

  useEffect(() => {
    if (initialPolicy) {
      setPolicy(initialPolicy);
    }
  }, [initialPolicy]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [nextAgents, nextPlaybooks] = await Promise.all([
        client.listAgents(),
        client.listPlaybooks(),
      ]);
      setAgents(nextAgents);
      setPlaybooks(nextPlaybooks);
    } catch (caught) {
      setError(errorText(caught, t("Could not load Agent Team settings.")));
    } finally {
      setLoading(false);
    }
  }, [client, t]);

  useEffect(() => {
    void load();
  }, [load]);

  const builtinRoles = useMemo(() => {
    const byId = new Map(agents.map((agent) => [agent.agent_id, agent]));
    return BUILTIN_ROLE_IDS.map((id) => byId.get(id)).filter(
      (agent): agent is AgentTeamAgentProfile => agent !== undefined,
    );
  }, [agents]);

  const reviewer = useMemo(
    () => agents.find((agent) => agent.agent_id === "reviewer") ?? null,
    [agents],
  );

  const providerOptions = useMemo(() => {
    const options =
      availableProviders.length > 0
        ? availableProviders.map((provider) => ({
            id: provider.provider_id,
            label:
              provider.display_name ||
              providerDisplayName(provider.provider_id),
          }))
        : COMMON_PROVIDERS.map((id) => ({
            id,
            label: providerDisplayName(id),
          }));
    const current = editor?.draft.provider.trim();
    if (current && !options.some((option) => option.id === current)) {
      options.unshift({ id: current, label: providerDisplayName(current) });
    }
    return options;
  }, [availableProviders, editor?.draft.provider]);

  const modelOptions = useMemo(() => {
    const providerId = editor?.draft.provider.trim() ?? "";
    const provider = availableProviders.find(
      (candidate) => candidate.provider_id === providerId,
    );
    const options = (provider?.models ?? []).map((model) => ({
      id: model.model_id,
      label: model.model_id,
    }));
    const current = editor?.draft.model.trim();
    if (current && !options.some((option) => option.id === current)) {
      options.unshift({ id: current, label: current });
    }
    if (options.length === 0) {
      options.push({ id: "", label: t("Default") });
    }
    return options;
  }, [availableProviders, editor?.draft.provider, editor?.draft.model, t]);

  const mutate = async (
    action: () => Promise<void>,
    success: string,
  ): Promise<void> => {
    if (busy) {
      return;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await action();
      setNotice(success);
    } catch (caught) {
      setError(
        errorText(caught, t("The Agent Team change could not be saved.")),
      );
    } finally {
      setBusy(false);
    }
  };

  const updateDraft = (patch: Partial<RoleDraft>) => {
    setEditor((current) => {
      if (!current) {
        return current;
      }
      return { ...current, draft: { ...current.draft, ...patch } };
    });
  };

  const toggleRoleEditor = (agent: AgentTeamAgentProfile) => {
    const baseDraft = draftFromAgent(agent);
    setEditor((current) =>
      current?.agent.agent_id === agent.agent_id
        ? null
        : {
            agent,
            draft: {
              ...baseDraft,
              reasoning_effort: normalizeReasoningEffort(
                availableProviders,
                baseDraft.provider,
                baseDraft.model,
                baseDraft.reasoning_effort,
              ),
            },
          },
    );
  };

  const closeEditor = () => {
    setEditor(null);
  };

  const replaceAgent = (saved: AgentTeamAgentProfile) => {
    setAgents((rows) => {
      const index = rows.findIndex((row) => row.agent_id === saved.agent_id);
      if (index < 0) {
        return [...rows, saved];
      }
      return rows.map((row, i) => (i === index ? saved : row));
    });
  };

  const saveAgent = () => {
    const current = editor;
    if (!current) {
      return;
    }
    const agentId = current.agent.agent_id;
    if (!isBuiltinRoleId(agentId)) {
      return;
    }
    const draft = current.draft;
    const effectiveEffort = normalizeReasoningEffort(
      availableProviders,
      draft.provider,
      draft.model,
      draft.reasoning_effort,
    );
    const input: AgentTeamAgentUpsertInput = {
      agent_id: agentId,
      provider: draft.provider.trim() || null,
      model: draft.model.trim() || null,
      reasoning_effort: effectiveEffort.trim() || null,
      prefer_heterogeneous: draft.prefer_heterogeneous,
    };
    void mutate(async () => {
      const saved = await client.upsertAgent(input);
      replaceAgent(saved);
      setEditor(null);
    }, t("Team Agent saved."));
  };

  const resetAgent = (agentId: string) => {
    if (!isBuiltinRoleId(agentId)) {
      return;
    }
    void mutate(async () => {
      const next = await client.resetAgent(agentId);
      setAgents(next);
      setEditor(null);
    }, t("Team Agent reset to defaults."));
  };

  const toggleReviewHeterogeneous = (next: boolean) => {
    void mutate(async () => {
      const saved = await client.upsertAgent({
        agent_id: "reviewer",
        prefer_heterogeneous: next,
      });
      replaceAgent(saved);
    }, t("Heterogeneous routing updated."));
  };

  const savePolicy = () => {
    void mutate(async () => {
      const next = await client.updatePolicy({
        max_concurrency: policy.max_concurrency,
        auto_merge_if_clean: policy.auto_merge_if_clean,
        review_rounds_limit: policy.review_rounds_limit,
        auto_feedback_to_lead: policy.auto_feedback_to_lead,
      });
      setPolicy(next);
    }, t("Collaboration policy saved."));
  };

  const tabs: readonly { id: SettingsTab; label: string }[] = [
    { id: "roles", label: t("Built-in Roles") },
    { id: "policy", label: t("Collaboration Policy") },
    { id: "workflow", label: t("Automatic Workflow") },
  ];

  const routeLabel = (agent: AgentTeamAgentProfile) => {
    const provider = availableProviders.find(
      (candidate) => candidate.provider_id === agent.provider,
    );
    const descriptor = provider?.models.find(
      (model) => model.model_id === agent.model,
    );
    const model = descriptor?.display_name || agent.model;
    const effort = agent.reasoning_effort?.trim();
    return effort ? `${model} · ${capitalize(effort)}` : model;
  };

  const renderRoleEditor = (agent: AgentTeamAgentProfile) => {
    if (!editor || editor.agent.agent_id !== agent.agent_id) {
      return null;
    }
    const draft = editor.draft;
    const effortMetadata = resolveEffortMetadata(
      availableProviders,
      draft.provider,
      draft.model,
    );
    const effortOptions: string[] = effortMetadata
      ? [...effortMetadata.supported]
      : [...EFFORT_OPTIONS];
    if (
      !effortMetadata &&
      draft.reasoning_effort &&
      !effortOptions.includes(draft.reasoning_effort)
    ) {
      effortOptions.unshift(draft.reasoning_effort);
    }
    const displayedEffort = effortMetadata
      ? (matchSupportedEffort(effortMetadata, draft.reasoning_effort) ??
        effortMetadata.defaultEffort)
      : draft.reasoning_effort;
    return (
      <section
        aria-label={t("Edit @{id}", { id: agent.agent_id })}
        data-testid="agent-team-agent-editor"
        className="flex flex-col gap-2.5 border-t border-border bg-surface-muted/45 px-3.5 pb-3.5 pt-3"
      >
        <div className="grid grid-cols-3 gap-2.5">
          <label className="flex flex-col gap-1 text-[0.6875rem] text-muted-foreground">
            <span>{t("Provider")}</span>
            <select
              aria-label={t("Provider")}
              className={SELECT_CLASS}
              value={draft.provider}
              onChange={(event) => {
                const providerId = event.target.value;
                const provider = availableProviders.find(
                  (candidate) => candidate.provider_id === providerId,
                );
                const firstModel = provider?.models[0];
                const modelId = firstModel?.model_id ?? draft.model;
                updateDraft({
                  provider: providerId,
                  model: modelId,
                  reasoning_effort: normalizeReasoningEffort(
                    availableProviders,
                    providerId,
                    modelId,
                    draft.reasoning_effort,
                  ),
                });
              }}
            >
              {providerOptions.map((option) => (
                <option key={option.id} value={option.id}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <label className="flex flex-col gap-1 text-[0.6875rem] text-muted-foreground">
            <span>{t("Model")}</span>
            <select
              aria-label={t("Model")}
              className={cn(SELECT_CLASS, "font-mono")}
              value={draft.model}
              onChange={(event) => {
                const modelId = event.target.value;
                updateDraft({
                  model: modelId,
                  reasoning_effort: normalizeReasoningEffort(
                    availableProviders,
                    draft.provider,
                    modelId,
                    draft.reasoning_effort,
                  ),
                });
              }}
            >
              {modelOptions.map((option) => (
                <option key={option.id} value={option.id}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
          <label className="flex flex-col gap-1 text-[0.6875rem] text-muted-foreground">
            <span>{t("Reasoning effort")}</span>
            <select
              aria-label={t("Reasoning effort")}
              className={SELECT_CLASS}
              value={displayedEffort}
              onChange={(event) =>
                updateDraft({ reasoning_effort: event.target.value })
              }
            >
              {displayedEffort === "" ? (
                <option value="">{t("Default")}</option>
              ) : null}
              {effortOptions.map((effort) => (
                <option key={effort} value={effort}>
                  {capitalize(effort)}
                </option>
              ))}
            </select>
          </label>
        </div>
        <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface p-2">
          <div className="flex flex-col">
            <span className="text-xs font-medium text-foreground">
              {t("Heterogeneous avoidance (Upstream + Main)")}
            </span>
            <span className="text-[0.65rem] text-muted-foreground">
              {t(
                "Avoid upstream worker providers and the Main Session provider.",
              )}
            </span>
          </div>
          <Switch
            checked={draft.prefer_heterogeneous}
            label={t("Heterogeneous avoidance (Upstream + Main)")}
            onChange={(next) => updateDraft({ prefer_heterogeneous: next })}
          />
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Button
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={() => resetAgent(agent.agent_id)}
          >
            {t("Reset to default")}
          </Button>
          <div className="flex items-center gap-2">
            <Button size="sm" variant="ghost" onClick={closeEditor}>
              {t("Cancel")}
            </Button>
            <Button size="sm" disabled={busy} onClick={saveAgent}>
              {t("Save")}
            </Button>
          </div>
        </div>
      </section>
    );
  };

  const listedPlaybooks = playbooks.filter(
    (playbook) => playbook.playbook_id !== BUILTIN_WORKFLOW_ID,
  );

  return (
    <div className="flex flex-col gap-4">
      <p className="text-xs text-muted-foreground">
        {t(
          "Model routing for the 4 built-in roles and the automatic collaboration workflow.",
        )}
      </p>
      <div
        role="tablist"
        aria-label={t("Agent Team")}
        className="flex flex-wrap items-center gap-1 border-b border-border pb-1"
      >
        {tabs.map((entry) => (
          <button
            key={entry.id}
            type="button"
            role="tab"
            aria-selected={tab === entry.id}
            onClick={() => {
              setTab(entry.id);
              setEditor(null);
            }}
            className={cn(
              "rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors",
              "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              tab === entry.id
                ? "bg-surface-raised text-foreground shadow-sm"
                : "text-muted-foreground hover:bg-surface-muted hover:text-foreground",
            )}
          >
            {entry.label}
          </button>
        ))}
      </div>
      {error ? (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      ) : null}
      {notice ? <p className="text-xs text-success">{notice}</p> : null}
      {tab === "roles" ? (
        <div className="flex flex-col gap-3">
          {loading ? (
            <p className="text-xs text-muted-foreground">
              {t("Loading Team Agents…")}
            </p>
          ) : builtinRoles.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No Team Agents configured.")}
            </p>
          ) : (
            <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface">
              {builtinRoles.map((agent) => {
                const editing = editor?.agent.agent_id === agent.agent_id;
                return (
                  <li
                    key={agent.agent_id}
                    data-testid={`agent-team-agent-${agent.agent_id}`}
                  >
                    <div className="flex items-center justify-between gap-3.5 px-3.5 py-3">
                      <div className="flex min-w-0 items-center gap-2">
                        <span className="font-mono text-xs font-semibold text-accent">
                          @{agent.agent_id}
                        </span>
                        <span className="truncate text-xs text-muted-foreground">
                          {t(roleDescription(agent.agent_id))}
                        </span>
                      </div>
                      <div className="flex shrink-0 items-center gap-3">
                        <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                          <AgentLogo
                            providerId={agent.provider}
                            className="size-3.5"
                          />
                          <span>{routeLabel(agent)}</span>
                        </span>
                        <Button
                          size="sm"
                          variant="outline"
                          aria-label={
                            editing
                              ? t("Collapse @{id}", { id: agent.agent_id })
                              : t("Edit @{id}", { id: agent.agent_id })
                          }
                          onClick={() => toggleRoleEditor(agent)}
                        >
                          {editing ? t("Collapse") : t("Edit")}
                        </Button>
                      </div>
                    </div>
                    {editing ? renderRoleEditor(agent) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      ) : tab === "policy" ? (
        <div className="flex flex-col gap-4">
          <div className="flex flex-col divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface">
            <div className="flex items-center justify-between gap-3 px-3.5 py-3">
              <label
                htmlFor="agent-team-max-concurrency"
                className="flex flex-col gap-0.5"
              >
                <span className="text-sm font-medium text-foreground">
                  {t("Max concurrent workers per thread")}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t(
                    "Waiting-for-decision states release slots automatically.",
                  )}
                </span>
              </label>
              <Input
                id="agent-team-max-concurrency"
                type="number"
                min={1}
                max={16}
                aria-label={t("Max concurrent workers per thread")}
                className="w-18 text-center tabular-nums"
                value={policy.max_concurrency}
                onChange={(event) =>
                  setPolicy((current) => ({
                    ...current,
                    max_concurrency: Number(event.target.value) || 1,
                  }))
                }
              />
            </div>
            <div className="flex items-center justify-between gap-3 px-3.5 py-3">
              <label
                htmlFor="agent-team-review-rounds"
                className="flex flex-col gap-0.5"
              >
                <span className="text-sm font-medium text-foreground">
                  {t("Max review rework rounds per direction")}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t(
                    "Exceeding the limit escalates to the Leader or the user.",
                  )}
                </span>
              </label>
              <Input
                id="agent-team-review-rounds"
                type="number"
                min={1}
                max={10}
                aria-label={t("Max review rework rounds per direction")}
                className="w-18 text-center tabular-nums"
                value={policy.review_rounds_limit}
                onChange={(event) =>
                  setPolicy((current) => ({
                    ...current,
                    review_rounds_limit: Number(event.target.value) || 1,
                  }))
                }
              />
            </div>
            <div className="flex items-center justify-between gap-3 px-3.5 py-3">
              <div className="flex flex-col gap-0.5">
                <span className="text-sm font-medium text-foreground">
                  {t("Auto-merge after review passes")}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t("Merges clean worktrees in order and verifies globally.")}
                </span>
              </div>
              <Switch
                checked={policy.auto_merge_if_clean}
                label={t("Auto-merge after review passes")}
                onChange={(next) =>
                  setPolicy((current) => ({
                    ...current,
                    auto_merge_if_clean: next,
                  }))
                }
              />
            </div>
            <div className="flex items-center justify-between gap-3 px-3.5 py-3">
              <div className="flex flex-col gap-0.5">
                <span className="text-sm font-medium text-foreground">
                  {t("Prefer heterogeneous Provider for review")}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t("Avoids the same provider as the implementer.")}
                </span>
              </div>
              <Switch
                checked={reviewer?.prefer_heterogeneous ?? false}
                label={t("Prefer heterogeneous Provider for review")}
                disabled={busy || reviewer === null}
                onChange={toggleReviewHeterogeneous}
              />
            </div>
            <div className="flex items-center justify-between gap-3 px-3.5 py-3">
              <div className="flex flex-col gap-0.5">
                <span className="text-sm font-medium text-foreground">
                  {t("Auto-feedback results to lead session")}
                </span>
              </div>
              <Switch
                checked={policy.auto_feedback_to_lead !== false}
                label={t("Auto-feedback results to lead session")}
                onChange={(next) =>
                  setPolicy((current) => ({
                    ...current,
                    auto_feedback_to_lead: next,
                  }))
                }
              />
            </div>
          </div>
          <div className="flex justify-end">
            <Button size="sm" disabled={busy} onClick={savePolicy}>
              {t("Save policy")}
            </Button>
          </div>
        </div>
      ) : (
        <div className="flex flex-col gap-3">
          <section
            data-testid="agent-team-workflow-orchestrator-delivery"
            className="rounded-lg border border-border bg-surface"
          >
            <div className="flex flex-col gap-2.5 px-3.5 py-3">
              <div className="flex items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="font-mono text-xs font-semibold text-accent">
                    orchestrator-delivery
                  </span>
                  <span className="text-xs text-muted-foreground">
                    · {t("Default automatic workflow")}
                  </span>
                </div>
                <Badge tone="info">{t("Built-in")}</Badge>
              </div>
              <div className="flex flex-wrap items-center gap-1.5 text-[0.65rem] text-muted-foreground">
                {BUILTIN_WORKFLOW_STEPS.map((step, index) => (
                  <span key={step} className="inline-flex items-center gap-1.5">
                    {index > 0 ? <span aria-hidden="true">→</span> : null}
                    <span
                      className={cn(
                        "inline-flex items-center rounded border border-border bg-surface-muted px-1.5 py-0.5",
                        step.includes("human gate") &&
                          "border-warning/40 bg-warning-surface text-warning",
                      )}
                    >
                      {t(step)}
                    </span>
                  </span>
                ))}
              </div>
            </div>
          </section>
          <div className="flex flex-col gap-2">
            <h3 className="text-xs font-semibold text-foreground">
              {t("Playbooks")}
            </h3>
            {loading ? (
              <p className="text-xs text-muted-foreground">
                {t("Loading Playbooks…")}
              </p>
            ) : listedPlaybooks.length === 0 ? (
              <p className="text-xs text-muted-foreground">
                {t("No Playbooks available.")}
              </p>
            ) : (
              <ul className="flex flex-col divide-y divide-border overflow-hidden rounded-lg border border-border bg-surface">
                {listedPlaybooks.map((playbook) => (
                  <li
                    key={playbook.playbook_id}
                    data-testid={`agent-team-playbook-${playbook.playbook_id}`}
                    className="flex flex-col gap-2 px-3.5 py-3"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-mono text-xs font-semibold text-accent">
                        @{playbook.playbook_id}
                      </span>
                      <span className="text-sm font-medium text-foreground">
                        {playbookLocalizedDisplayName(
                          playbook.playbook_id,
                          playbook,
                          t,
                        )}
                      </span>
                      {playbook.builtin ? (
                        <Badge tone="info">{t("Built-in")}</Badge>
                      ) : null}
                    </div>
                    <p className="text-xs text-muted-foreground">
                      {playbookLocalizedDescription(
                        playbook.playbook_id,
                        playbook,
                        t,
                      )}
                    </p>
                    {playbook.stages.length > 0 ? (
                      <ol className="flex flex-wrap items-center gap-1.5 text-[0.65rem] text-muted-foreground">
                        {playbook.stages.map((stage) => (
                          <li
                            key={stage.stage_id}
                            className="inline-flex items-center gap-1 rounded border border-border bg-surface-muted px-1.5 py-0.5"
                          >
                            <span>
                              {playbookStageDisplayTitle(
                                stage.stage_id,
                                playbook,
                                t,
                              )}
                            </span>
                            <span className="text-foreground">
                              {t(gateLabel(stage.gate))}
                            </span>
                          </li>
                        ))}
                      </ol>
                    ) : null}
                  </li>
                ))}
              </ul>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
