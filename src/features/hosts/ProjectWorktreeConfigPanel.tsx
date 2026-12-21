import type {
  Project,
  QuickActionCommand,
  QuickActionSummary,
  QuickActionTrustStatus,
  UpdateWorktreeConfigRequest,
  WorktreeConfigResponse,
  WorktreeSetupStartup,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  CheckCircle2,
  Copy,
  Link,
  Lock,
  Plus,
  Save,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Spinner } from "@/components/ui/spinner";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

type EditableAction = {
  action_id: string;
  command: string;
  args: string;
  cwd: string;
  env: Record<string, string>;
  trust: QuickActionTrustStatus;
};

const INPUT_CLASS =
  "h-7 w-full min-w-0 rounded-md border border-border bg-surface-raised px-2 font-mono text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-55";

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
  initialConfig = null,
  onConfigChange,
  onClose,
}: {
  project: Project;
  loadConfig: (projectId: string) => Promise<WorktreeConfigResponse>;
  saveConfig: (
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ) => Promise<WorktreeConfigResponse>;
  editableByHost: boolean;
  initialConfig?: WorktreeConfigResponse | null;
  onConfigChange?: (response: WorktreeConfigResponse) => void;
  onClose: () => void;
}) {
  const t = useT();
  // The initial response is captured once so a parent summary update never
  // resets local dirty state while the editor is open.
  const initialConfigRef = useRef(initialConfig);
  const initial = initialConfigRef.current;
  const onConfigChangeRef = useRef(onConfigChange);
  const [loading, setLoading] = useState(initial === null);
  const [saving, setSaving] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [editable, setEditable] = useState(
    editableByHost && (initial ? initial.editable : true),
  );
  const [warnings, setWarnings] = useState<WorktreeConfigResponse["warnings"]>(
    initial?.warnings ?? [],
  );
  const [copy, setCopy] = useState<string[]>(initial?.copy ?? []);
  const [shared, setShared] = useState<string[]>(
    initial?.shared_directories ?? [],
  );
  const [startup, setStartup] = useState<WorktreeSetupStartup>(
    initial?.setup_startup === "immediate" ? "immediate" : "wait",
  );
  const [setupActions, setSetupActions] = useState<EditableAction[]>(
    initial ? initial.setup_actions.map(actionFromSummary) : [],
  );
  const [archiveActions, setArchiveActions] = useState<EditableAction[]>(
    initial ? initial.archive_actions.map(actionFromSummary) : [],
  );
  const [copyInput, setCopyInput] = useState("");
  const [sharedInput, setSharedInput] = useState("");
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    onConfigChangeRef.current = onConfigChange;
  }, [onConfigChange]);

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
    if (initialConfigRef.current) {
      return;
    }
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    setError(null);
    setNotice(null);
    void loadConfig(project.project_id)
      .then((response) => {
        if (!cancelled) {
          apply(response);
          setLoading(false);
          onConfigChangeRef.current?.(response);
        }
      })
      .catch((caught: unknown) => {
        if (!cancelled) {
          setLoadError(
            failureOr(caught, t("Could not load worktree settings.")),
          );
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
      onConfigChangeRef.current?.(response);
      setNotice(
        t("Saved .braid/config.toml. Edited commands require approval again."),
      );
    } catch (caught) {
      setError(failureOr(caught, t("Could not save worktree settings.")));
    } finally {
      setSaving(false);
    }
  };

  const renderPathCard = (mode: "copy" | "shared") => {
    const isCopy = mode === "copy";
    const items = isCopy ? copy : shared;
    const input = isCopy ? copyInput : sharedInput;
    const title = isCopy
      ? t("Copied gitignored files")
      : t("Shared directories");
    return (
      <div
        key={mode}
        className="flex min-w-0 flex-col gap-2 rounded-lg border border-border bg-surface p-2.5"
      >
        <div className="flex items-center justify-between gap-2">
          <span className="flex min-w-0 items-center gap-1.5 text-xs font-semibold text-foreground">
            {isCopy ? (
              <Copy
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
            ) : (
              <Link
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
            )}
            {title}
          </span>
          <span className="inline-flex min-w-4 shrink-0 items-center justify-center rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[0.6rem] font-medium text-muted-foreground tabular-nums">
            {items.length}
          </span>
        </div>
        <div className="flex min-h-6 flex-wrap content-start gap-1.5">
          {items.length === 0 ? (
            <span className="text-[0.65rem] text-muted-foreground">
              {isCopy
                ? t("No files to copy yet.")
                : t("No shared directories yet.")}
            </span>
          ) : (
            items.map((path, index) => (
              <span
                key={`${mode}-${path}`}
                className={cn(
                  "inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 font-mono text-[0.65rem] text-foreground",
                  isCopy
                    ? "border-border bg-surface-muted"
                    : "border-accent/40 bg-accent/10",
                )}
              >
                {isCopy ? null : (
                  <Link
                    aria-hidden="true"
                    className="size-2.5 shrink-0 text-accent"
                  />
                )}
                {path}
                <button
                  type="button"
                  aria-label={t("Remove {path}", { path })}
                  title={t("Remove {path}", { path })}
                  disabled={!editable}
                  className="inline-flex size-4 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-danger/15 hover:text-danger focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-40"
                  onClick={() => {
                    if (isCopy) {
                      setCopy((current) =>
                        current.filter((_, position) => position !== index),
                      );
                    } else {
                      setShared((current) =>
                        current.filter((_, position) => position !== index),
                      );
                    }
                    setDirty(true);
                  }}
                >
                  <X aria-hidden="true" className="size-3" />
                </button>
              </span>
            ))
          )}
        </div>
        <div className="mt-auto flex gap-1.5">
          <input
            aria-label={isCopy ? t("Copy path") : t("Shared directory")}
            placeholder={
              isCopy
                ? t("Copy path e.g. .env")
                : t("Shared dir e.g. node_modules")
            }
            className={cn(INPUT_CLASS, "flex-1")}
            value={input}
            disabled={!editable}
            onChange={(event) => {
              if (isCopy) {
                setCopyInput(event.target.value);
              } else {
                setSharedInput(event.target.value);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                addPath(mode);
              }
            }}
          />
          <Button
            size="sm"
            variant="outline"
            className="shrink-0"
            disabled={!editable}
            onClick={() => addPath(mode)}
          >
            {isCopy ? t("Add copy") : t("Add shared")}
          </Button>
        </div>
      </div>
    );
  };

  const renderActions = (
    actions: EditableAction[],
    setter: typeof setSetupActions,
    prefix: string,
    title: string,
    description: string,
  ) => (
    <section className="flex flex-col gap-2 border-t border-border pt-3">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h5 className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
            {title}
            {actions.length > 0 ? (
              <span className="inline-flex min-w-4 items-center justify-center rounded-full border border-border bg-surface-muted px-1.5 py-0.5 text-[0.6rem] font-medium text-muted-foreground tabular-nums">
                {actions.length}
              </span>
            ) : null}
          </h5>
          <p className="text-[0.65rem] text-muted-foreground">{description}</p>
        </div>
        <Button
          size="sm"
          variant="outline"
          className="shrink-0"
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
          <Plus aria-hidden="true" className="size-3.5" />
          {t("Add action")}
        </Button>
      </div>
      {actions.length === 0 ? (
        <div className="rounded-lg border border-dashed border-border-strong bg-surface/60 px-2.5 py-3 text-center text-xs text-muted-foreground">
          {t("No actions configured.")}
        </div>
      ) : (
        <div className="flex flex-col gap-2">
          {actions.map((action, index) => (
            <div
              key={`${action.action_id}-${index}`}
              className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-2.5"
            >
              <div className="flex flex-wrap items-end gap-2">
                <label className="flex w-32 shrink-0 flex-col gap-0.5">
                  <span className="text-[0.6rem] text-muted-foreground">
                    {t("Action id")}
                  </span>
                  <input
                    aria-label={t("Action id")}
                    className={cn(INPUT_CLASS, "w-32")}
                    value={action.action_id}
                    disabled={!editable}
                    onChange={(event) =>
                      updateAction(setter, index, {
                        action_id: event.target.value,
                      })
                    }
                  />
                </label>
                <Badge tone={trustTone(action.trust)} className="mb-1">
                  {trustLabel(action.trust, t)}
                </Badge>
                <Button
                  size="sm"
                  variant="ghost"
                  aria-label={t("Remove")}
                  title={t("Remove")}
                  disabled={!editable}
                  className="mb-0.5 ml-auto size-7 shrink-0 px-0 text-danger hover:bg-danger-surface hover:text-danger"
                  onClick={() => {
                    setter((current) =>
                      current.filter((_, position) => position !== index),
                    );
                    setDirty(true);
                  }}
                >
                  <X aria-hidden="true" className="size-3.5" />
                </Button>
              </div>
              <div className="grid gap-2 sm:grid-cols-2">
                <label className="flex min-w-0 flex-col gap-0.5">
                  <span className="text-[0.6rem] text-muted-foreground">
                    {t("Command")}
                  </span>
                  <input
                    aria-label={t("Command")}
                    placeholder={t("Command (e.g. pnpm)")}
                    className={INPUT_CLASS}
                    value={action.command}
                    disabled={!editable}
                    onChange={(event) =>
                      updateAction(setter, index, {
                        command: event.target.value,
                      })
                    }
                  />
                </label>
                <label className="flex min-w-0 flex-col gap-0.5">
                  <span className="text-[0.6rem] text-muted-foreground">
                    {t("Arguments (space separated)")}
                  </span>
                  <input
                    aria-label={t("Arguments")}
                    placeholder={t("Arguments (space separated)")}
                    className={INPUT_CLASS}
                    value={action.args}
                    disabled={!editable}
                    onChange={(event) =>
                      updateAction(setter, index, {
                        args: event.target.value,
                      })
                    }
                  />
                </label>
              </div>
            </div>
          ))}
        </div>
      )}
    </section>
  );

  return (
    <div
      data-testid="worktree-config-panel"
      className="mx-2.5 mb-2.5 flex flex-col gap-3 rounded-lg border border-border bg-background/40 p-3.5"
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-2">
            <h4 className="text-xs font-semibold text-foreground">
              {t("Worktree cold start")}
            </h4>
            {!loading && !loadError ? (
              <Badge tone={dirty ? "warning" : "success"}>
                {dirty ? t("Unsaved changes") : t("Saved")}
              </Badge>
            ) : null}
          </div>
          <p className="text-xs text-muted-foreground">
            {t("Configured in .braid/config.toml for {project}.", {
              project: project.name,
            })}
          </p>
        </div>
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Close")}
          title={t("Close")}
          className="size-7 shrink-0 px-0"
          onClick={onClose}
        >
          <X aria-hidden="true" className="size-4" />
        </Button>
      </div>

      {loading ? (
        <p className="flex items-center gap-2 text-xs text-muted-foreground">
          <Spinner className="size-3.5" />
          {t("Loading worktree settings…")}
        </p>
      ) : loadError ? (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-lg border border-danger/30 bg-danger-surface px-3 py-2.5 text-xs text-danger"
        >
          <AlertTriangle
            aria-hidden="true"
            className="mt-0.5 size-4 shrink-0"
          />
          <p>{loadError}</p>
        </div>
      ) : (
        <>
          {!editable ? (
            <div className="flex items-start gap-2 rounded-lg border border-warning/40 bg-warning-surface px-3 py-2 text-xs">
              <Lock
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0 text-warning"
              />
              <p className="text-muted-foreground">
                {editableByHost
                  ? t(
                      "This project cannot edit .braid/config.toml (missing folder or not a Git repository).",
                    )
                  : t(
                      "Worktree settings are unavailable on this host version.",
                    )}
              </p>
            </div>
          ) : null}

          <section className="flex flex-col gap-2">
            <div className="flex flex-col gap-0.5">
              <h5 className="text-xs font-semibold text-foreground">
                {t("Startup order")}
              </h5>
              <p className="text-[0.65rem] text-muted-foreground">
                {t("Whether the first message waits for setup to finish.")}
              </p>
            </div>
            <fieldset
              aria-label={t("Startup order")}
              className="m-0 grid gap-2 border-0 p-0 sm:grid-cols-2"
            >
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
              ].map((option) => {
                const selected = startup === option.value;
                return (
                  <button
                    key={option.value}
                    type="button"
                    disabled={!editable}
                    aria-pressed={selected}
                    onClick={() => {
                      setStartup(option.value);
                      setDirty(true);
                    }}
                    className={cn(
                      "flex items-start gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-60",
                      selected
                        ? "border-accent bg-accent/5 ring-1 ring-accent/35"
                        : "border-border bg-surface hover:border-border-strong",
                    )}
                  >
                    <span
                      aria-hidden="true"
                      className={cn(
                        "mt-0.5 flex size-3.5 shrink-0 items-center justify-center rounded-full border",
                        selected
                          ? "border-accent bg-accent"
                          : "border-border-strong",
                      )}
                    >
                      {selected ? (
                        <span className="size-1.5 rounded-full bg-accent-foreground" />
                      ) : null}
                    </span>
                    <span className="flex min-w-0 flex-col">
                      <span className="text-xs font-semibold text-foreground">
                        {option.title}
                      </span>
                      <span className="text-[0.65rem] leading-snug text-muted-foreground">
                        {option.desc}
                      </span>
                    </span>
                  </button>
                );
              })}
            </fieldset>
          </section>

          <section className="flex flex-col gap-2 border-t border-border pt-3">
            <div className="flex flex-col gap-0.5">
              <h5 className="text-xs font-semibold text-foreground">
                {t("Files and directories")}
              </h5>
              <p className="text-[0.65rem] text-muted-foreground">
                {t(
                  "Copy ignored files or share directories with new worktrees.",
                )}
              </p>
            </div>
            <div className="grid gap-2 sm:grid-cols-2">
              {renderPathCard("copy")}
              {renderPathCard("shared")}
            </div>
          </section>

          {renderActions(
            setupActions,
            setSetupActions,
            "setup",
            t("Setup actions"),
            t(
              "Runs after a worktree is created; edited commands require approval again.",
            ),
          )}
          {renderActions(
            archiveActions,
            setArchiveActions,
            "archive",
            t("Archive actions"),
            t(
              "Runs when a worktree is archived; edited commands require approval again.",
            ),
          )}

          {warnings.length > 0 ? (
            <div className="flex items-start gap-2 rounded-lg border border-warning/40 bg-warning-surface px-3 py-2 text-xs text-warning">
              <AlertTriangle
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0"
              />
              <div className="flex flex-col gap-1">
                {warnings.map((warning, index) => (
                  <p key={`${warning.action_id}-${index}`}>{warning.message}</p>
                ))}
              </div>
            </div>
          ) : null}
          {error ? (
            <p role="alert" className="text-xs text-danger">
              {error}
            </p>
          ) : null}
          {notice ? (
            <p
              role="status"
              className="flex items-start gap-1.5 text-xs text-success"
            >
              <CheckCircle2
                aria-hidden="true"
                className="mt-0.5 size-3.5 shrink-0"
              />
              <span>{notice}</span>
            </p>
          ) : null}

          <div className="sticky -bottom-5 z-10 -mx-3.5 -mb-3.5 mt-1 flex items-center justify-between gap-3 rounded-b-lg border-t border-border bg-surface-muted px-3.5 py-2.5">
            <div className="flex min-w-0 items-center gap-1.5 text-[0.65rem] text-muted-foreground">
              {dirty ? (
                <Save aria-hidden="true" className="size-3.5 shrink-0" />
              ) : (
                <CheckCircle2
                  aria-hidden="true"
                  className="size-3.5 shrink-0"
                />
              )}
              <span className="truncate">
                {!editable
                  ? t("Read-only: changes cannot be saved.")
                  : dirty
                    ? t("You have unsaved changes.")
                    : t("All changes are saved to .braid/config.toml.")}
              </span>
            </div>
            <Button
              size="sm"
              className="shrink-0"
              disabled={!editable || saving || !dirty}
              onClick={() => void save()}
            >
              {saving ? (
                <>
                  <Spinner className="size-3" />
                  {t("Saving…")}
                </>
              ) : (
                t("Save changes")
              )}
            </Button>
          </div>
        </>
      )}
    </div>
  );
}
