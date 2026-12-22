import type {
  Project,
  UpdateWorktreeConfigRequest,
  WorktreeConfigResponse,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  Copy,
  Folder,
  FolderOpen,
  GitBranch,
} from "lucide-react";
import { type ReactElement, useEffect, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { ProjectWorktreeConfigPanel } from "./ProjectWorktreeConfigPanel";

export type ProjectsSettingsPanelProps = {
  projects: Project[];
  onToggleAutoWorktree?: (
    projectId: string,
    enabled: boolean,
  ) => Promise<void> | void;
  focusedProjectId?: string | null;
  onLoadWorktreeConfig?: (projectId: string) => Promise<WorktreeConfigResponse>;
  onSaveWorktreeConfig?: (
    projectId: string,
    body: UpdateWorktreeConfigRequest,
  ) => Promise<WorktreeConfigResponse>;
  editableByHost: boolean;
  loading?: boolean;
  error?: boolean;
};

type WorktreeSummary =
  | { status: "loading" }
  | { status: "ready"; config: WorktreeConfigResponse }
  | { status: "error" };

function configConfigured(config: WorktreeConfigResponse): boolean {
  return (
    config.copy.length > 0 ||
    config.shared_directories.length > 0 ||
    config.setup_actions.length > 0 ||
    config.archive_actions.length > 0 ||
    config.setup_startup === "immediate" ||
    config.warnings.length > 0
  );
}

/**
 * Settings → Projects. Every project starts collapsed and only one card expands
 * its worktree cold-start editor at a time. Each card summarizes the saved
 * configuration so the list stays scannable while keeping every existing policy
 * and cold-start control.
 */
export function ProjectsSettingsPanel({
  projects,
  onToggleAutoWorktree,
  focusedProjectId,
  onLoadWorktreeConfig,
  onSaveWorktreeConfig,
  editableByHost,
  loading = false,
  error = false,
}: ProjectsSettingsPanelProps): ReactElement {
  const t = useT();
  const [updatingProjects, setUpdatingProjects] = useState<
    Record<string, true>
  >({});
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [projectErrors, setProjectErrors] = useState<Record<string, string>>(
    {},
  );
  const [summaries, setSummaries] = useState<Record<string, WorktreeSummary>>(
    {},
  );
  const projectCards = useRef(new Map<string, HTMLLIElement>());
  const requestedProjects = useRef(new Set<string>());
  const requestTokens = useRef(new Map<string, number>());
  const tokenSequence = useRef(0);
  const mounted = useRef(true);
  const loadConfigRef = useRef(onLoadWorktreeConfig);
  const hasWorktreeConfig = Boolean(
    onLoadWorktreeConfig && onSaveWorktreeConfig,
  );

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  useEffect(() => {
    loadConfigRef.current = onLoadWorktreeConfig;
  }, [onLoadWorktreeConfig]);

  useEffect(() => {
    if (!focusedProjectId) {
      return;
    }
    const frame = requestAnimationFrame(() => {
      projectCards.current.get(focusedProjectId)?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [focusedProjectId]);

  const projectIds = projects.map((project) => project.project_id);
  const projectIdsKey = projectIds.join("\u0000");

  useEffect(() => {
    const ids = projectIdsKey ? projectIdsKey.split("\u0000") : [];
    if (!hasWorktreeConfig) {
      requestedProjects.current.clear();
      requestTokens.current.clear();
      setSummaries((current) =>
        Object.keys(current).length === 0 ? current : {},
      );
      return;
    }
    const active = new Set(ids);
    let pruned = false;
    for (const id of Array.from(requestedProjects.current)) {
      if (!active.has(id)) {
        requestedProjects.current.delete(id);
        requestTokens.current.delete(id);
        pruned = true;
      }
    }
    if (pruned) {
      setSummaries((current) => {
        if (!Object.keys(current).some((id) => !active.has(id))) {
          return current;
        }
        const next = { ...current };
        for (const id of Object.keys(next)) {
          if (!active.has(id)) {
            delete next[id];
          }
        }
        return next;
      });
    }
    const fresh = ids.filter((id) => !requestedProjects.current.has(id));
    if (fresh.length === 0) {
      return;
    }
    const load = loadConfigRef.current;
    if (!load) {
      return;
    }
    for (const id of fresh) {
      requestedProjects.current.add(id);
      tokenSequence.current += 1;
      const token = tokenSequence.current;
      requestTokens.current.set(id, token);
    }
    setSummaries((current) => {
      const next = { ...current };
      for (const id of fresh) {
        next[id] = { status: "loading" };
      }
      return next;
    });
    for (const id of fresh) {
      const token = requestTokens.current.get(id);
      void load(id)
        .then((response) => {
          if (!mounted.current || requestTokens.current.get(id) !== token) {
            return;
          }
          setSummaries((current) => ({
            ...current,
            [id]: { status: "ready", config: response },
          }));
        })
        .catch(() => {
          if (!mounted.current || requestTokens.current.get(id) !== token) {
            return;
          }
          setSummaries((current) => ({
            ...current,
            [id]: { status: "error" },
          }));
        });
    }
  }, [projectIdsKey, hasWorktreeConfig]);

  const toggleProject = async (project: Project, enabled: boolean) => {
    const toggle = onToggleAutoWorktree;
    if (!toggle) {
      return;
    }
    const projectId = project.project_id;
    setProjectErrors((current) => {
      const next = { ...current };
      delete next[projectId];
      return next;
    });
    setUpdatingProjects((current) => ({ ...current, [projectId]: true }));
    try {
      await toggle(projectId, enabled);
    } catch (caught) {
      setProjectErrors((current) => ({
        ...current,
        [projectId]: failureOr(caught, ""),
      }));
    } finally {
      setUpdatingProjects((current) => {
        const next = { ...current };
        delete next[projectId];
        return next;
      });
    }
  };

  const handleConfigChange = (
    projectId: string,
    response: WorktreeConfigResponse,
  ) => {
    // The panel's answer is newer than any summary read still in flight.
    requestTokens.current.delete(projectId);
    setSummaries((current) => ({
      ...current,
      [projectId]: { status: "ready", config: response },
    }));
  };

  const renderColdSummary = (projectId: string): ReactElement => {
    const summary = summaries[projectId];
    if (!summary || summary.status === "loading") {
      return (
        <span className="flex items-center gap-1.5 text-[0.65rem] text-muted-foreground">
          <Spinner size="sm" />
          {t("Loading…")}
        </span>
      );
    }
    if (summary.status === "error") {
      return (
        <span className="inline-flex items-center gap-1.5 text-[0.65rem] font-semibold text-danger">
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-danger"
          />
          {t("Failed to load")}
        </span>
      );
    }
    const config = summary.config;
    if (config.warnings.length > 0) {
      return (
        <span className="inline-flex items-center gap-1.5 text-[0.65rem] font-semibold text-warning">
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-warning"
          />
          {t("Configured · warnings")}
        </span>
      );
    }
    if (!configConfigured(config)) {
      return (
        <span className="inline-flex items-center gap-1.5 text-[0.65rem] font-semibold text-muted-foreground">
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-muted-foreground"
          />
          {t("Not configured")}
        </span>
      );
    }
    const parts: string[] = [];
    if (config.copy.length > 0) {
      parts.push(t("{count} copied", { count: config.copy.length }));
    }
    if (config.shared_directories.length > 0) {
      parts.push(
        t("{count} shared", { count: config.shared_directories.length }),
      );
    }
    if (config.setup_actions.length > 0) {
      parts.push(t("{count} setup", { count: config.setup_actions.length }));
    }
    if (config.archive_actions.length > 0) {
      parts.push(
        t("{count} archive", { count: config.archive_actions.length }),
      );
    }
    return (
      <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[0.65rem]">
        <span className="inline-flex items-center gap-1.5 font-semibold text-success">
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-success"
          />
          {t("Configured")}
        </span>
        {parts.length > 0 ? (
          <span className="text-muted-foreground">{parts.join(" · ")}</span>
        ) : null}
      </span>
    );
  };

  if (loading && projects.length === 0) {
    return (
      <div aria-busy="true" className="flex flex-col gap-3.5">
        <span className="sr-only">{t("Loading projects…")}</span>
        <Skeleton className="h-16 rounded-card border border-border bg-surface-muted" />
        <div className="flex flex-col gap-2.5">
          {[0, 1].map((index) => (
            <div
              key={index}
              className="flex flex-col gap-2 rounded-card border border-border bg-surface p-3.5"
            >
              <Skeleton className="h-3 w-1/3 rounded bg-surface-muted" />
              <Skeleton className="h-2.5 w-1/2 rounded bg-surface-muted" />
              <Skeleton className="h-2.5 w-2/3 rounded bg-surface-muted" />
            </div>
          ))}
        </div>
      </div>
    );
  }

  if (error && projects.length === 0) {
    return (
      <div
        role="alert"
        className="flex min-h-[330px] flex-col items-center justify-center gap-1.5 rounded-card border border-dashed border-danger/40 bg-surface/55 px-5 py-8 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 flex size-10 items-center justify-center rounded-card border border-danger/30 bg-danger-surface text-danger"
        >
          <AlertTriangle className="size-5" />
        </div>
        <p className="text-sm font-semibold text-foreground">
          {t("Could not load projects")}
        </p>
        <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">
          {t(
            "Could not read the project list for this host. Check the host connection and try again.",
          )}
        </p>
      </div>
    );
  }

  if (projects.length === 0) {
    return (
      <div
        role="status"
        className="flex min-h-[330px] flex-col items-center justify-center gap-1.5 rounded-card border border-dashed border-border-strong bg-surface/55 px-5 py-8 text-center"
      >
        <div
          aria-hidden="true"
          className="mb-1 flex size-10 items-center justify-center rounded-card border border-border bg-surface-muted text-muted-foreground"
        >
          <FolderOpen className="size-5" />
        </div>
        <p className="text-sm font-semibold text-foreground">
          {t("No projects registered on this host.")}
        </p>
        <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">
          {t(
            "Add a project from the main view first, then come back to configure auto worktree and cold start behavior.",
          )}
        </p>
      </div>
    );
  }

  const autoEnabled = projects.filter(
    (project) => project.auto_worktree === true,
  ).length;
  const coldConfigured = hasWorktreeConfig
    ? projects.filter((project) => {
        const summary = summaries[project.project_id];
        return summary?.status === "ready" && configConfigured(summary.config);
      }).length
    : 0;
  const overviewCells = [
    {
      key: "projects",
      icon: Folder,
      label: t("Projects"),
      value: (
        <span className="text-sm font-semibold text-foreground tabular-nums">
          {projects.length}
        </span>
      ),
      sub: t("Registered on this host"),
    },
    {
      key: "auto",
      icon: GitBranch,
      label: t("Auto worktree"),
      value: (
        <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-foreground tabular-nums">
          <span
            aria-hidden="true"
            className={cn(
              "size-1.5 shrink-0 rounded-full",
              autoEnabled > 0 ? "bg-accent" : "bg-muted-foreground",
            )}
          />
          {t("{enabled} / {total} enabled", {
            enabled: autoEnabled,
            total: projects.length,
          })}
        </span>
      ),
      sub: t("New threads get isolated worktrees."),
    },
    ...(hasWorktreeConfig
      ? [
          {
            key: "cold",
            icon: Copy,
            label: t("Worktree cold start"),
            value: (
              <span className="inline-flex items-center gap-1.5 text-sm font-semibold text-foreground tabular-nums">
                <span
                  aria-hidden="true"
                  className={cn(
                    "size-1.5 shrink-0 rounded-full",
                    coldConfigured > 0 ? "bg-success" : "bg-muted-foreground",
                  )}
                />
                {t("{configured} / {total} configured", {
                  configured: coldConfigured,
                  total: projects.length,
                })}
              </span>
            ),
            sub: t("Startup order, paths and actions."),
          },
        ]
      : []),
  ];

  return (
    <section
      className="flex flex-col gap-3.5"
      aria-label={t("Projects overview")}
    >
      <div
        className={cn(
          "grid grid-cols-1 overflow-hidden rounded-card border border-border bg-surface",
          hasWorktreeConfig ? "sm:grid-cols-3" : "sm:grid-cols-2",
        )}
      >
        {overviewCells.map((cell, index) => {
          const Icon = cell.icon;
          return (
            <div
              key={cell.key}
              className={cn(
                "flex min-w-0 items-center gap-2.5 px-3 py-2.5",
                index > 0 && "border-t border-border sm:border-t-0 sm:border-l",
              )}
            >
              <span
                aria-hidden="true"
                className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-accent/10 text-accent"
              >
                <Icon className="size-3.5" />
              </span>
              <div className="flex min-w-0 flex-col">
                <span className="text-[0.65rem] leading-tight text-muted-foreground">
                  {cell.label}
                </span>
                <span className="mt-0.5 flex min-w-0 items-center">
                  {cell.value}
                </span>
                <span className="mt-0.5 truncate text-[0.65rem] leading-tight text-muted-foreground">
                  {cell.sub}
                </span>
              </div>
            </div>
          );
        })}
      </div>

      <ul className="flex flex-col gap-2.5">
        {projects.map((project) => {
          const projectId = project.project_id;
          const pending = projectId in updatingProjects;
          const checked = project.auto_worktree === true;
          const expanded = expandedId === projectId;
          const initial = (project.name.trim().charAt(0) || "?").toUpperCase();
          const summary = summaries[projectId];
          return (
            <li
              key={projectId}
              ref={(element) => {
                if (element) {
                  projectCards.current.set(projectId, element);
                } else {
                  projectCards.current.delete(projectId);
                }
              }}
              data-project-card={projectId}
              tabIndex={-1}
              className={cn(
                "flex flex-col rounded-card border bg-surface outline-none transition-colors",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                expanded ? "border-border-strong shadow-lg" : "border-border",
              )}
            >
              <div className="flex items-start gap-2.5 px-3.5 py-2.5">
                <span
                  aria-hidden="true"
                  className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-surface-muted text-sm font-bold text-foreground"
                >
                  {initial}
                </span>
                <div className="flex min-w-0 flex-1 flex-col">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="truncate text-sm font-semibold text-foreground">
                      {project.name}
                    </span>
                    <Badge
                      tone="neutral"
                      className="gap-1 rounded-md px-1.5 py-0 font-mono text-[0.65rem]"
                    >
                      <GitBranch
                        aria-hidden="true"
                        className="size-2.5 text-muted-foreground"
                      />
                      {project.default_branch}
                    </Badge>
                  </div>
                  <span
                    className="mt-0.5 truncate font-mono text-[0.65rem] text-muted-foreground"
                    title={project.root_path}
                  >
                    {project.root_path}
                  </span>
                </div>
              </div>

              <div
                className={cn(
                  "border-t border-border",
                  !expanded &&
                    "overflow-hidden rounded-b-[calc(var(--radius-card)-1px)]",
                )}
              >
                <div className="flex items-center justify-between gap-4 px-3.5 py-2.5">
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <span className="text-xs font-semibold text-foreground">
                      {t("Auto worktree")}
                    </span>
                    <span className="text-[0.65rem] text-muted-foreground">
                      {t(
                        "Automatically create an isolated Git worktree for new threads.",
                      )}
                    </span>
                  </div>
                  <label
                    htmlFor={`project-auto-worktree-${projectId}`}
                    className="relative inline-flex shrink-0 cursor-pointer items-center"
                  >
                    <input
                      id={`project-auto-worktree-${projectId}`}
                      type="checkbox"
                      aria-label={t("Auto worktree for {name}", {
                        name: project.name,
                      })}
                      aria-busy={pending || undefined}
                      className="peer sr-only"
                      checked={checked}
                      disabled={pending}
                      onChange={(event) =>
                        void toggleProject(project, event.target.checked)
                      }
                    />
                    <span
                      aria-hidden="true"
                      className={cn(
                        "relative inline-block h-5 w-9 rounded-full border transition-colors",
                        "peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-focus",
                        checked
                          ? "border-accent bg-accent"
                          : "border-border bg-surface-muted",
                        pending && "opacity-45",
                      )}
                    >
                      <span
                        aria-hidden="true"
                        className={cn(
                          "absolute top-1/2 left-0.5 size-4 -translate-y-1/2 rounded-full shadow-sm transition-transform",
                          checked
                            ? "translate-x-4 bg-accent-foreground"
                            : "bg-surface-raised",
                        )}
                      />
                    </span>
                  </label>
                </div>

                {hasWorktreeConfig ? (
                  <div className="flex items-center justify-between gap-4 border-t border-border bg-surface-muted/30 px-3.5 py-2.5">
                    <div className="flex min-w-0 flex-col gap-1">
                      <span className="text-xs font-semibold text-foreground">
                        {t("Worktree cold start")}
                      </span>
                      {renderColdSummary(projectId)}
                    </div>
                    <Button
                      size="sm"
                      variant="outline"
                      className="shrink-0"
                      aria-expanded={expanded}
                      data-testid={`worktree-config-toggle-${projectId}`}
                      onClick={() =>
                        setExpandedId((current) =>
                          current === projectId ? null : projectId,
                        )
                      }
                    >
                      {expanded ? t("Collapse") : t("Configure")}
                      {expanded ? (
                        <ChevronUp aria-hidden="true" className="size-3.5" />
                      ) : (
                        <ChevronDown aria-hidden="true" className="size-3.5" />
                      )}
                    </Button>
                  </div>
                ) : null}
              </div>

              {projectErrors[projectId] ? (
                <div
                  role="alert"
                  className="mx-3.5 mt-2.5 flex items-start gap-2 rounded-md border border-danger/30 bg-danger-surface px-2.5 py-2 text-xs text-danger"
                >
                  <AlertTriangle
                    aria-hidden="true"
                    className="mt-0.5 size-3.5 shrink-0"
                  />
                  <span>{projectErrors[projectId]}</span>
                </div>
              ) : null}

              {expanded &&
              hasWorktreeConfig &&
              onLoadWorktreeConfig &&
              onSaveWorktreeConfig ? (
                <ProjectWorktreeConfigPanel
                  project={project}
                  loadConfig={onLoadWorktreeConfig}
                  saveConfig={onSaveWorktreeConfig}
                  editableByHost={editableByHost}
                  initialConfig={
                    summary?.status === "ready" ? summary.config : null
                  }
                  onConfigChange={(response) =>
                    handleConfigChange(projectId, response)
                  }
                  onClose={() =>
                    setExpandedId((current) =>
                      current === projectId ? null : current,
                    )
                  }
                />
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
