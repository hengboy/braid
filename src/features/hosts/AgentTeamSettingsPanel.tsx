import type {
  AgentTeamAgentPreviewPromptParams,
  AgentTeamAgentPreviewPromptResult,
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPermissionPolicy,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookGateKind,
  AgentTeamPolicy,
  AgentTeamPolicyUpdateParams,
  ProviderSummary,
} from "@braid/protocol-ts";
import { Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

/** Client contract used by Settings → Agent Team. */
export type AgentTeamSettingsClient = {
  listAgents: () => Promise<AgentTeamAgentProfile[]>;
  listPlaybooks: () => Promise<AgentTeamPlaybookDefinition[]>;
  upsertAgent: (
    input: AgentTeamAgentUpsertInput,
  ) => Promise<AgentTeamAgentProfile>;
  resetAgent: (agentId?: string) => Promise<AgentTeamAgentProfile[]>;
  deleteAgent: (agentId: string) => Promise<void>;
  previewAgentPrompt: (
    params: AgentTeamAgentPreviewPromptParams,
  ) => Promise<AgentTeamAgentPreviewPromptResult>;
  updatePolicy: (
    params: AgentTeamPolicyUpdateParams,
  ) => Promise<AgentTeamPolicy>;
};

export type AgentTeamSettingsPanelProps = {
  client: AgentTeamSettingsClient;
  availableProviders?: readonly ProviderSummary[];
  initialPolicy?: AgentTeamPolicy | null;
  /** Optional tab requested by a deep link: agents, policy or playbooks. */
  initialTab?: string | null;
};

type SettingsTab = "agents" | "policy" | "playbooks";

const DEFAULT_POLICY: AgentTeamPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_limit: 2,
  auto_feedback_to_lead: true,
};

const PERMISSION_OPTIONS: readonly AgentTeamPermissionPolicy[] = [
  "read_only",
  "auto_write",
  "isolated_write",
  "full_access",
];

const EFFORT_OPTIONS = ["low", "medium", "high", "xhigh"] as const;

const SELECT_CLASS =
  "h-8 w-full rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

type AgentDraft = {
  agent_id: string;
  display_name: string;
  provider: string;
  model: string;
  reasoning_effort: string;
  permission_policy: AgentTeamPermissionPolicy;
  prefer_heterogeneous: boolean;
  system_prompt: string;
};

type AgentEditor =
  | { mode: "edit"; agent: AgentTeamAgentProfile; draft: AgentDraft }
  | { mode: "create"; draft: AgentDraft }
  | null;

function normalizeTab(raw: string | null | undefined): SettingsTab {
  return raw === "policy" || raw === "playbooks" ? raw : "agents";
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

function draftFromAgent(agent: AgentTeamAgentProfile): AgentDraft {
  return {
    agent_id: agent.agent_id,
    display_name: agent.display_name,
    provider: agent.provider,
    model: agent.model,
    reasoning_effort: agent.reasoning_effort ?? "",
    permission_policy: agent.permission_policy,
    prefer_heterogeneous: agent.prefer_heterogeneous,
    system_prompt: agent.system_prompt,
  };
}

function emptyDraft(provider: string, model: string): AgentDraft {
  return {
    agent_id: "",
    display_name: "",
    provider,
    model,
    reasoning_effort: "",
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "",
  };
}

function permissionLabel(policy: AgentTeamPermissionPolicy): string {
  switch (policy) {
    case "read_only":
      return "Read-only";
    case "auto_write":
      return "Auto write";
    case "isolated_write":
      return "Isolated worktree";
    case "full_access":
      return "Full access";
    default:
      return policy;
  }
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
 * Settings → Agent Team. Core settings for built-in and custom Team Agents,
 * collaboration policy and built-in Playbooks; no plugin runtime is involved.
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
  const [editor, setEditor] = useState<AgentEditor>(null);
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  const [preview, setPreview] =
    useState<AgentTeamAgentPreviewPromptResult | null>(null);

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

  const providerOptions = useMemo(() => {
    const options = availableProviders.map((provider) => ({
      id: provider.provider_id,
      label: provider.display_name || provider.provider_id,
    }));
    const current = editor?.draft.provider.trim();
    if (current && !options.some((option) => option.id === current)) {
      options.unshift({ id: current, label: current });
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
      label: model.display_name || model.model_id,
    }));
    const current = editor?.draft.model.trim();
    if (current && !options.some((option) => option.id === current)) {
      options.unshift({ id: current, label: current });
    }
    return options;
  }, [availableProviders, editor?.draft.provider, editor?.draft.model]);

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

  const updateDraft = (patch: Partial<AgentDraft>) => {
    setEditor((current) => {
      if (!current) {
        return current;
      }
      const next = { ...current.draft, ...patch };
      return { ...current, draft: next };
    });
    setPreview(null);
  };

  const openEdit = (agent: AgentTeamAgentProfile) => {
    setPreview(null);
    setConfirmDelete(null);
    setEditor({ mode: "edit", agent, draft: draftFromAgent(agent) });
  };

  const openCreate = () => {
    const firstProvider = availableProviders[0];
    const providerId = firstProvider?.provider_id ?? "codex";
    const modelId = firstProvider?.models[0]?.model_id ?? "default";
    setPreview(null);
    setConfirmDelete(null);
    setEditor({
      mode: "create",
      draft: emptyDraft(providerId, modelId),
    });
  };

  const saveAgent = () => {
    const current = editor;
    if (!current) {
      return;
    }
    const draft = current.draft;
    const agentId = draft.agent_id.trim();
    if (current.mode === "create" && !/^[a-z0-9_-]{2,32}$/.test(agentId)) {
      setError(t("Agent id must be 2–32 lowercase letters, digits, _ or -."));
      return;
    }
    const input: AgentTeamAgentUpsertInput =
      current.mode === "create"
        ? {
            agent_id: agentId,
            display_name: draft.display_name.trim() || agentId,
            provider: draft.provider.trim() || null,
            model: draft.model.trim() || null,
            reasoning_effort: draft.reasoning_effort.trim() || null,
            permission_policy: draft.permission_policy,
            prefer_heterogeneous: draft.prefer_heterogeneous,
            system_prompt: draft.system_prompt.trim() || null,
          }
        : {
            agent_id: current.agent.agent_id,
            provider: draft.provider.trim() || null,
            model: draft.model.trim() || null,
            reasoning_effort: draft.reasoning_effort.trim() || null,
            prefer_heterogeneous: draft.prefer_heterogeneous,
            ...(current.agent.builtin
              ? {}
              : {
                  display_name: draft.display_name.trim() || null,
                  permission_policy: draft.permission_policy,
                  system_prompt: draft.system_prompt.trim() || null,
                }),
          };
    void mutate(async () => {
      const saved = await client.upsertAgent(input);
      setAgents((rows) => {
        const index = rows.findIndex((row) => row.agent_id === saved.agent_id);
        if (index < 0) {
          return [...rows, saved];
        }
        return rows.map((row, i) => (i === index ? saved : row));
      });
      setEditor(null);
    }, t("Team Agent saved."));
  };

  const resetAgent = (agentId: string) => {
    void mutate(async () => {
      const next = await client.resetAgent(agentId);
      setAgents(next);
      setEditor(null);
    }, t("Team Agent reset to defaults."));
  };

  const deleteAgent = (agentId: string) => {
    void mutate(async () => {
      await client.deleteAgent(agentId);
      setAgents((rows) => rows.filter((row) => row.agent_id !== agentId));
      setConfirmDelete(null);
      setEditor(null);
    }, t("Team Agent deleted."));
  };

  const toggleHeterogeneous = (agent: AgentTeamAgentProfile, next: boolean) => {
    void mutate(async () => {
      const saved = await client.upsertAgent({
        agent_id: agent.agent_id,
        prefer_heterogeneous: next,
      });
      setAgents((rows) =>
        rows.map((row) => (row.agent_id === saved.agent_id ? saved : row)),
      );
    }, t("Heterogeneous routing updated."));
  };

  const previewPrompt = () => {
    const current = editor;
    if (current?.mode !== "edit" || current.agent.builtin) {
      return;
    }
    void mutate(async () => {
      const result = await client.previewAgentPrompt({
        agent_id: current.agent.agent_id,
        system_prompt_override: current.draft.system_prompt.trim() || null,
        permission_policy_override: current.draft.permission_policy,
      });
      setPreview(result);
    }, t("Prompt preview updated."));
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
    { id: "agents", label: `${t("Team Agents")} (${agents.length})` },
    { id: "policy", label: t("Collaboration Policy") },
    { id: "playbooks", label: `${t("Playbooks")} (${playbooks.length})` },
  ];

  const renderAgentEditor = (current: NonNullable<AgentEditor>) => {
    const draft = current.draft;
    const editing = current.mode === "edit" ? current.agent : null;
    const builtin = editing?.builtin === true;
    return (
      <section
        aria-label={
          current.mode === "create"
            ? t("Create Team Agent")
            : t("Edit Team Agent")
        }
        data-testid="agent-team-agent-editor"
        className="flex flex-col gap-3 rounded-md border border-border-strong bg-surface p-3"
      >
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-sm font-semibold text-foreground">
            {current.mode === "create"
              ? t("Create Team Agent")
              : `@${draft.agent_id}`}
          </h3>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              setEditor(null);
              setPreview(null);
            }}
          >
            {t("Cancel")}
          </Button>
        </div>
        <div className="grid grid-cols-2 gap-3">
          {current.mode === "create" ? (
            <>
              <div className="flex flex-col gap-1 text-xs text-muted-foreground">
                {t("Agent id")}
                <Input
                  aria-label={t("Agent id")}
                  value={draft.agent_id}
                  onChange={(event) =>
                    updateDraft({ agent_id: event.target.value })
                  }
                  placeholder="docs"
                />
              </div>
              <div className="flex flex-col gap-1 text-xs text-muted-foreground">
                {t("Display name")}
                <Input
                  aria-label={t("Display name")}
                  value={draft.display_name}
                  onChange={(event) =>
                    updateDraft({ display_name: event.target.value })
                  }
                />
              </div>
            </>
          ) : null}
          <div className="flex flex-col gap-1 text-xs text-muted-foreground">
            {t("Provider")}
            {providerOptions.length > 0 ? (
              <select
                aria-label={t("Provider")}
                className={SELECT_CLASS}
                value={draft.provider}
                onChange={(event) => {
                  const providerId = event.target.value;
                  const provider = availableProviders.find(
                    (candidate) => candidate.provider_id === providerId,
                  );
                  updateDraft({
                    provider: providerId,
                    model: provider?.models[0]?.model_id ?? draft.model,
                    reasoning_effort:
                      provider?.models[0]?.default_reasoning_effort ?? "",
                  });
                }}
              >
                {providerOptions.map((option) => (
                  <option key={option.id} value={option.id}>
                    {option.label}
                  </option>
                ))}
              </select>
            ) : (
              <Input
                aria-label={t("Provider")}
                value={draft.provider}
                onChange={(event) =>
                  updateDraft({ provider: event.target.value })
                }
              />
            )}
          </div>
          <div className="flex flex-col gap-1 text-xs text-muted-foreground">
            {t("Model")}
            {modelOptions.length > 0 ? (
              <select
                aria-label={t("Model")}
                className={SELECT_CLASS}
                value={draft.model}
                onChange={(event) =>
                  updateDraft({
                    model: event.target.value,
                    reasoning_effort:
                      availableProviders
                        .find(
                          (candidate) =>
                            candidate.provider_id === draft.provider,
                        )
                        ?.models.find(
                          (model) => model.model_id === event.target.value,
                        )?.default_reasoning_effort ?? "",
                  })
                }
              >
                {modelOptions.map((option) => (
                  <option key={option.id} value={option.id}>
                    {option.label}
                  </option>
                ))}
              </select>
            ) : (
              <Input
                aria-label={t("Model")}
                value={draft.model}
                onChange={(event) => updateDraft({ model: event.target.value })}
              />
            )}
          </div>
          <div className="flex flex-col gap-1 text-xs text-muted-foreground">
            {t("Reasoning effort")}
            <select
              aria-label={t("Reasoning effort")}
              className={SELECT_CLASS}
              value={draft.reasoning_effort}
              onChange={(event) =>
                updateDraft({ reasoning_effort: event.target.value })
              }
            >
              <option value="">{t("Default")}</option>
              {EFFORT_OPTIONS.map((effort) => (
                <option key={effort} value={effort}>
                  {effort}
                </option>
              ))}
            </select>
          </div>
          {current.mode === "create" || !builtin ? (
            <>
              <div className="flex flex-col gap-1 text-xs text-muted-foreground">
                {t("Permission policy")}
                <select
                  aria-label={t("Permission policy")}
                  className={SELECT_CLASS}
                  value={draft.permission_policy}
                  onChange={(event) =>
                    updateDraft({
                      permission_policy: event.target
                        .value as AgentTeamPermissionPolicy,
                    })
                  }
                >
                  {PERMISSION_OPTIONS.map((option) => (
                    <option key={option} value={option}>
                      {t(permissionLabel(option))}
                    </option>
                  ))}
                </select>
              </div>
              {editing ? (
                <div className="flex flex-col gap-1 text-xs text-muted-foreground">
                  {t("Display name")}
                  <Input
                    aria-label={t("Display name")}
                    value={draft.display_name}
                    onChange={(event) =>
                      updateDraft({ display_name: event.target.value })
                    }
                  />
                </div>
              ) : null}
            </>
          ) : null}
        </div>
        <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface-muted p-2">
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
        {current.mode === "create" || !builtin ? (
          <div className="flex flex-col gap-1 text-xs text-muted-foreground">
            {t("System prompt")}
            <textarea
              aria-label={t("System prompt")}
              value={draft.system_prompt}
              onChange={(event) =>
                updateDraft({ system_prompt: event.target.value })
              }
              rows={5}
              className="w-full resize-y rounded-md border border-border bg-surface-raised px-2 py-1.5 text-xs text-foreground focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            />
          </div>
        ) : null}
        {preview ? (
          <div className="flex flex-col gap-2 rounded-md border border-border bg-surface-muted p-2 text-xs">
            <span className="font-medium text-foreground">
              {t("Prompt preview")}
            </span>
            <pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded bg-surface p-2 text-[0.65rem] text-muted-foreground">
              {preview.composed_prompt}
            </pre>
          </div>
        ) : null}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            {builtin && editing ? (
              <Button
                size="sm"
                variant="outline"
                disabled={busy}
                onClick={() => resetAgent(editing.agent_id)}
              >
                {t("Reset to default")}
              </Button>
            ) : null}
            {!builtin && editing ? (
              <Button
                size="sm"
                variant="outline"
                disabled={busy}
                onClick={previewPrompt}
              >
                {t("Preview prompt")}
              </Button>
            ) : null}
          </div>
          <div className="flex items-center gap-2">
            {!builtin && editing ? (
              confirmDelete === editing.agent_id ? (
                <>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() => setConfirmDelete(null)}
                  >
                    {t("Cancel")}
                  </Button>
                  <Button
                    size="sm"
                    variant="danger"
                    disabled={busy}
                    onClick={() => deleteAgent(editing.agent_id)}
                  >
                    {t("Delete Team Agent")}
                  </Button>
                </>
              ) : (
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={busy}
                  onClick={() => setConfirmDelete(editing.agent_id)}
                >
                  <Trash2 aria-hidden="true" className="size-3.5" />
                  {t("Delete")}
                </Button>
              )
            ) : null}
            <Button size="sm" disabled={busy} onClick={saveAgent}>
              {t("Save")}
            </Button>
          </div>
        </div>
      </section>
    );
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs text-muted-foreground">
          {t(
            "Manage Team Agents, model overrides, collaboration policies and Playbooks.",
          )}
        </p>
        {tab === "agents" && !editor ? (
          <Button size="sm" variant="outline" onClick={openCreate}>
            <Plus aria-hidden="true" className="size-3.5" />
            {t("Add Team Agent")}
          </Button>
        ) : null}
      </div>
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
              setPreview(null);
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
      {tab === "agents" ? (
        <div className="flex flex-col gap-3">
          {editor ? renderAgentEditor(editor) : null}
          <p className="text-[0.65rem] text-muted-foreground">
            {t(
              "Team Agents inherit the Main Session permission mode; @scout and @reviewer default to read-only under Supervised, while @implementer defaults to Supervised → isolated_worktree.",
            )}
          </p>
          {loading ? (
            <p className="text-xs text-muted-foreground">
              {t("Loading Team Agents…")}
            </p>
          ) : agents.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No Team Agents configured.")}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {agents.map((agent) => (
                <li
                  key={agent.agent_id}
                  data-testid={`agent-team-agent-${agent.agent_id}`}
                  className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-xs text-accent">
                      @{agent.agent_id}
                    </span>
                    <span className="text-sm font-medium text-foreground">
                      {agent.display_name}
                    </span>
                    <Badge tone={agent.builtin ? "info" : "neutral"}>
                      {agent.builtin ? t("Built-in") : t("Custom")}
                    </Badge>
                    <Badge tone="neutral">
                      {t(permissionLabel(agent.permission_policy))}
                    </Badge>
                    {agent.can_delegate ? (
                      <Badge tone="neutral">
                        {t("Delegation depth {depth}", {
                          depth: agent.max_child_depth,
                        })}
                      </Badge>
                    ) : null}
                    <Button
                      size="sm"
                      variant="outline"
                      className="ml-auto"
                      aria-label={t("Edit @{id}", { id: agent.agent_id })}
                      onClick={() => openEdit(agent)}
                    >
                      {t("Edit")}
                    </Button>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                    <span>
                      {agent.provider}/{agent.model}
                    </span>
                    {agent.reasoning_effort ? (
                      <span>{agent.reasoning_effort}</span>
                    ) : null}
                    <span className="ml-auto flex items-center gap-2">
                      <span className="text-[0.65rem]">
                        {t("Heterogeneous avoidance (Upstream + Main)")}
                      </span>
                      <Switch
                        checked={agent.prefer_heterogeneous}
                        label={t("Heterogeneous avoidance (Upstream + Main)")}
                        disabled={busy}
                        onChange={(next) => toggleHeterogeneous(agent, next)}
                      />
                    </span>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : tab === "policy" ? (
        <div className="flex flex-col gap-4">
          <div className="flex flex-wrap gap-2 text-xs text-muted-foreground">
            <span>{`${t("Max concurrency")} ${policy.max_concurrency}`}</span>
            <span>{`${t("Review rounds limit")} ${policy.review_rounds_limit}`}</span>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div className="flex flex-col gap-1 text-xs text-muted-foreground">
              {t("Max concurrency")}
              <Input
                type="number"
                min={1}
                max={16}
                aria-label={t("Max concurrency")}
                value={policy.max_concurrency}
                onChange={(event) =>
                  setPolicy((current) => ({
                    ...current,
                    max_concurrency: Number(event.target.value) || 1,
                  }))
                }
              />
            </div>
            <div className="flex flex-col gap-1 text-xs text-muted-foreground">
              {t("Review rounds limit")}
              <Input
                type="number"
                min={1}
                max={10}
                aria-label={t("Review rounds limit")}
                value={policy.review_rounds_limit}
                onChange={(event) =>
                  setPolicy((current) => ({
                    ...current,
                    review_rounds_limit: Number(event.target.value) || 1,
                  }))
                }
              />
            </div>
          </div>
          <div className="flex flex-col gap-2">
            <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface p-2.5">
              <span className="text-xs text-foreground">
                {t("Auto-merge clean worktrees")}
              </span>
              <Switch
                checked={policy.auto_merge_if_clean}
                label={t("Auto-merge clean worktrees")}
                onChange={(next) =>
                  setPolicy((current) => ({
                    ...current,
                    auto_merge_if_clean: next,
                  }))
                }
              />
            </div>
            <div className="flex items-center justify-between gap-3 rounded-md border border-border bg-surface p-2.5">
              <span className="text-xs text-foreground">
                {t("Auto-feedback results to lead session")}
              </span>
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
          {loading ? (
            <p className="text-xs text-muted-foreground">
              {t("Loading Playbooks…")}
            </p>
          ) : playbooks.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("No Playbooks available.")}
            </p>
          ) : (
            <ul className="flex flex-col gap-2">
              {playbooks.map((playbook) => (
                <li
                  key={playbook.playbook_id}
                  className="flex flex-col gap-2 rounded-md border border-border bg-surface p-3"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-xs text-accent">
                      @{playbook.playbook_id}
                    </span>
                    <span className="text-sm font-medium text-foreground">
                      {playbook.display_name}
                    </span>
                  </div>
                  <p className="text-xs text-muted-foreground">
                    {playbook.description}
                  </p>
                  <ol className="flex flex-wrap items-center gap-1.5 text-[0.65rem] text-muted-foreground">
                    {playbook.stages.map((stage) => (
                      <li
                        key={stage.stage_id}
                        className="inline-flex items-center gap-1 rounded border border-border bg-surface-muted px-1.5 py-0.5"
                      >
                        <span>{stage.title}</span>
                        <span className="text-foreground">
                          {t(gateLabel(stage.gate))}
                        </span>
                      </li>
                    ))}
                  </ol>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </div>
  );
}
