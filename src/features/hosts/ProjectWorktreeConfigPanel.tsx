import type {
  Project,
  QuickActionCommand,
  QuickActionSummary,
  QuickActionTrustStatus,
  UpdateWorktreeConfigRequest,
  WorktreeConfigResponse,
  WorktreeSetupStartup,
} from "@braid/protocol-ts";
import { useEffect, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";

type EditableAction = {
  action_id: string;
  command: string;
  args: string;
  cwd: string;
  env: Record<string, string>;
  trust: QuickActionTrustStatus;
};

function actionFromSummary(summary: QuickActionSummary): EditableAction {
  const first = summary.commands[0];
  return {
    action_id: summary.action_id,
    command: first?.command ?? "",
    args: (first?.args ?? []).join(" "),
    cwd: first?.cwd ?? ".",
    env: first?.env ?? {},
    trust: summary.trust,
  };
}

function toCommand(action: EditableAction): QuickActionCommand {
  return {
    action_id: action.action_id,
    command: action.command.trim(),
    args: action.args.trim() ? action.args.trim().split(/\s+/) : [],
    cwd: action.cwd.trim() || ".",
    env: action.env,
  };
}

function trustTone(trust: QuickActionTrustStatus): BadgeTone {
  return trust === "trusted" ? "success" : "warning";
}

function trustLabel(
  trust: QuickActionTrustStatus,
  t: ReturnType<typeof useT>,
): string {
  if (trust === "trusted") {
    return t("Trusted");
  }
  if (trust === "hash_changed") {
    return t("Command changed · approval required");
  }
  return t("Untrusted · asks before first run");
}

export function ProjectWorktreeConfigPanel({
  project,
  loadConfig,
  saveConfig,
  editableByHost,
  onClose,
}: {
  project: Project;
  loadConfig: (projectId: string) => Promise<WorktreeConfigResponse>;
  saveConfig: (
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ) => Promise<WorktreeConfigResponse>;
  editableByHost: boolean;
  onClose: () => void;
}) {
  const t = useT();
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [editable, setEditable] = useState(editableByHost);
  const [warnings, setWarnings] = useState<WorktreeConfigResponse["warnings"]>(
    [],
  );
  const [copy, setCopy] = useState<string[]>([]);
  const [shared, setShared] = useState<string[]>([]);
  const [startup, setStartup] = useState<WorktreeSetupStartup>("wait");
  const [setupActions, setSetupActions] = useState<EditableAction[]>([]);
  const [archiveActions, setArchiveActions] = useState<EditableAction[]>([]);
  const [copyInput, setCopyInput] = useState("");
  const [sharedInput, setSharedInput] = useState("");
  const [dirty, setDirty] = useState(false);

  const apply = (response: WorktreeConfigResponse) => {
    setCopy(response.copy);
    setShared(response.shared_directories);
    setStartup(response.setup_startup === "immediate" ? "immediate" : "wait");
    setSetupActions(response.setup_actions.map(actionFromSummary));
    setArchiveActions(response.archive_actions.map(actionFromSummary));
    setWarnings(response.warnings);
    setEditable(editableByHost && response.editable);
    setDirty(false);
  };

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    setNotice(null);
    void loadConfig(project.project_id)
      .then((response) => {
        if (!cancelled) {
          apply(response);
          setLoading(false);
        }
      })
      .catch((caught: unknown) => {
        if (!cancelled) {
          setError(failureOr(caught, t("Could not load worktree settings.")));
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [project.project_id]);

  const validatePath = (value: string): string | null => {
    const trimmed = value.trim();
    if (!trimmed) {
      return t("Enter a path first.");
    }
    const parts = trimmed.split("/");
    if (
      trimmed.startsWith("/") ||
      parts.includes("..") ||
      parts.includes(".git")
    ) {
      return t(
        "Path must stay inside the repository and cannot reference .git.",
      );
    }
    return null;
  };

  const addPath = (mode: "copy" | "shared") => {
    const input = mode === "copy" ? copyInput : sharedInput;
    const value = input.trim();
    const problem = validatePath(value);
    if (problem) {
      setError(problem);
      return;
    }
    if (mode === "copy" && copy.includes(value)) {
      setError(t("That path is already listed."));
      return;
    }
    if (mode === "shared" && shared.includes(value)) {
      setError(t("That path is already listed."));
      return;
    }
    setError(null);
    if (mode === "copy") {
      setCopy((current) => [...current, value]);
      setCopyInput("");
    } else {
      setShared((current) => [...current, value]);
      setSharedInput("");
    }
    setDirty(true);
  };

  const updateAction = (
    setter: typeof setSetupActions,
    index: number,
    patch: Partial<EditableAction>,
  ) => {
    setter((current) =>
      current.map((action, position) =>
        position === index
          ? { ...action, ...patch, trust: "untrusted" }
          : action,
      ),
    );
    setDirty(true);
  };

  const save = async () => {
    if (saving || !editable) {
      return;
    }
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      const response = await saveConfig(project.project_id, {
        copy,
        shared_directories: shared,
        setup_startup: startup === "immediate" ? "immediate" : "wait",
        setup_actions: setupActions
          .filter((action) => action.command.trim())
          .map(toCommand),
        archive_actions: archiveActions
          .filter((action) => action.command.trim())
          .map(toCommand),
      });
      apply(response);
      setNotice(
        t("Saved .braid/config.toml. Edited commands require approval again."),
      );
    } catch (caught) {
      setError(failureOr(caught, t("Could not save worktree settings.")));
    } finally {
      setSaving(false);
    }
  };

  const renderActions = (
    actions: EditableAction[],
    setter: typeof setSetupActions,
    prefix: string,
    title: string,
  ) => (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between">
        <h4 className="text-xs font-semibold text-foreground">{title}</h4>
        <Button
          size="sm"
          variant="ghost"
          disabled={!editable}
          onClick={() => {
            const nextNumber = actions.length + 1;
            setter((current) => [
              ...current,
              {
                action_id: `${prefix}-${nextNumber}`,
                command: "",
                args: "",
                cwd: ".",
                env: {},
                trust: "untrusted",
              },
            ]);
            setDirty(true);
          }}
        >
          {t("Add action")}
        </Button>
      </div>
      {actions.length === 0 ? (
        <p className="text-xs text-muted-foreground">
          {t("No actions configured.")}
        </p>
      ) : null}
      {actions.map((action, index) => (
        <div
          key={`${action.action_id}-${index}`}
          className="flex flex-col gap-1.5 rounded-md border border-border bg-surface p-2"
        >
          <div className="flex flex-wrap items-center gap-2">
            <input
              aria-label={t("Action id")}
              className="w-28 rounded border border-border bg-surface-muted px-1.5 py-1 font-mono text-xs"
              value={action.action_id}
              disabled={!editable}
              onChange={(event) =>
                updateAction(setter, index, { action_id: event.target.value })
              }
            />
            <Badge tone={trustTone(action.trust)}>
              {trustLabel(action.trust, t)}
            </Badge>
            <Button
              size="sm"
              variant="ghost"
              disabled={!editable}
              onClick={() => {
                setter((current) =>
                  current.filter((_, position) => position !== index),
                );
                setDirty(true);
              }}
            >
              {t("Remove")}
            </Button>
          </div>
          <div className="grid gap-1.5 sm:grid-cols-2">
            <input
              aria-label={t("Command")}
              placeholder={t("Command (e.g. pnpm)")}
              className="rounded border border-border bg-surface-muted px-1.5 py-1 font-mono text-xs"
              value={action.command}
              disabled={!editable}
              onChange={(event) =>
                updateAction(setter, index, { command: event.target.value })
              }
            />
            <input
              aria-label={t("Arguments")}
              placeholder={t("Arguments (space separated)")}
              className="rounded border border-border bg-surface-muted px-1.5 py-1 font-mono text-xs"
              value={action.args}
              disabled={!editable}
              onChange={(event) =>
                updateAction(setter, index, { args: event.target.value })
              }
            />
          </div>
        </div>
      ))}
    </div>
  );

  return (
    <div
      data-testid="worktree-config-panel"
      className="flex flex-col gap-3 rounded-md border border-border-strong bg-surface-muted/40 p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <div>
          <h3 className="text-xs font-semibold uppercase tracking-wide text-foreground">
            {t("Worktree cold start")}
          </h3>
          <p className="text-xs text-muted-foreground">
            {t("Configured in .braid/config.toml for {project}.", {
              project: project.name,
            })}
          </p>
        </div>
        <div className="flex items-center gap-1.5">
          <Badge tone={dirty ? "warning" : "success"}>
            {dirty ? t("Unsaved changes") : t("Saved")}
          </Badge>
          <Button size="sm" variant="ghost" onClick={onClose}>
            {t("Close")}
          </Button>
        </div>
      </div>

      {loading ? (
        <p className="text-xs text-muted-foreground">
          {t("Loading worktree settings…")}
        </p>
      ) : (
        <>
          {!editable ? (
            <p className="rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-muted-foreground">
              {editableByHost
                ? t(
                    "This project cannot edit .braid/config.toml (missing folder or not a Git repository).",
                  )
                : t("Worktree settings are unavailable on this host version.")}
            </p>
          ) : null}
          <div className="flex flex-col gap-1.5">
            <h4 className="text-xs font-semibold text-foreground">
              {t("Startup order")}
            </h4>
            <div className="grid gap-2 sm:grid-cols-2">
              {[
                {
                  value: "wait" as const,
                  title: t("Wait for setup before starting the agent"),
                  desc: t(
                    "The first message stays queued until setup finishes.",
                  ),
                },
                {
                  value: "immediate" as const,
                  title: t("Start the agent immediately"),
                  desc: t("Setup runs in the background beside the agent."),
                },
              ].map((option) => (
                <button
                  key={option.value}
                  type="button"
                  disabled={!editable}
                  onClick={() => {
                    setStartup(option.value);
                    setDirty(true);
                  }}
                  className={
                    startup === option.value
                      ? "rounded-md border border-accent bg-surface p-2 text-left"
                      : "rounded-md border border-border bg-surface p-2 text-left opacity-80"
                  }
                >
                  <span className="block text-xs font-medium text-foreground">
                    {option.title}
                  </span>
                  <span className="block text-[0.7rem] text-muted-foreground">
                    {option.desc}
                  </span>
                </button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            <h4 className="text-xs font-semibold text-foreground">
              {t("Copied gitignored files and shared directories")}
            </h4>
            <div className="flex flex-wrap gap-1.5">
              {copy.map((path, index) => (
                <span
                  key={`copy-${path}`}
                  className="inline-flex items-center gap-1 rounded border border-border bg-surface px-1.5 py-0.5 font-mono text-xs"
                >
                  {path}
                  <button
                    type="button"
                    aria-label={t("Remove {path}", { path })}
                    disabled={!editable}
                    onClick={() => {
                      setCopy((current) =>
                        current.filter((_, position) => position !== index),
                      );
                      setDirty(true);
                    }}
                  >
                    ×
                  </button>
                </span>
              ))}
              {shared.map((path, index) => (
                <span
                  key={`shared-${path}`}
                  className="inline-flex items-center gap-1 rounded border border-accent/40 bg-surface px-1.5 py-0.5 font-mono text-xs"
                >
                  ↗ {path}
                  <button
                    type="button"
                    aria-label={t("Remove {path}", { path })}
                    disabled={!editable}
                    onClick={() => {
                      setShared((current) =>
                        current.filter((_, position) => position !== index),
                      );
                      setDirty(true);
                    }}
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>
            <div className="grid gap-1.5 sm:grid-cols-2">
              <div className="flex gap-1">
                <input
                  aria-label={t("Copy path")}
                  placeholder={t("Copy path e.g. .env")}
                  className="min-w-0 flex-1 rounded border border-border bg-surface px-1.5 py-1 font-mono text-xs"
                  value={copyInput}
                  disabled={!editable}
                  onChange={(event) => setCopyInput(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      addPath("copy");
                    }
                  }}
                />
                <Button
                  size="sm"
                  variant="outline"
                  disabled={!editable}
                  onClick={() => addPath("copy")}
                >
                  {t("Add copy")}
                </Button>
              </div>
              <div className="flex gap-1">
                <input
                  aria-label={t("Shared directory")}
                  placeholder={t("Shared dir e.g. node_modules")}
                  className="min-w-0 flex-1 rounded border border-border bg-surface px-1.5 py-1 font-mono text-xs"
                  value={sharedInput}
                  disabled={!editable}
                  onChange={(event) => setSharedInput(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      addPath("shared");
                    }
                  }}
                />
                <Button
                  size="sm"
                  variant="outline"
                  disabled={!editable}
                  onClick={() => addPath("shared")}
                >
                  {t("Add shared")}
                </Button>
              </div>
            </div>
          </div>

          {renderActions(
            setupActions,
            setSetupActions,
            "setup",
            t("Setup actions"),
          )}
          {renderActions(
            archiveActions,
            setArchiveActions,
            "archive",
            t("Archive actions"),
          )}

          {warnings.length > 0 ? (
            <div className="rounded-md border border-warning/40 bg-surface px-2 py-1.5 text-xs text-warning">
              {warnings.map((warning, index) => (
                <p key={`${warning.action_id}-${index}`}>{warning.message}</p>
              ))}
            </div>
          ) : null}
          {error ? (
            <p role="alert" className="text-xs text-danger">
              {error}
            </p>
          ) : null}
          {notice ? (
            <p role="status" className="text-xs text-success">
              {notice}
            </p>
          ) : null}
          <div className="flex justify-end gap-2">
            <Button
              size="sm"
              disabled={!editable || saving || !dirty}
              onClick={() => void save()}
            >
              {saving ? t("Saving…") : t("Save changes")}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}
