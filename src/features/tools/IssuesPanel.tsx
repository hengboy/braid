import type { Project, ProjectIssues } from "@braid/protocol-ts";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ExternalLink } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import {
  ALL_PROJECTS,
  buildToolListSections,
  isExternalUrl,
  SORT_RECENT,
  type SortOrder,
  ToolListToolbar,
} from "./toolListToolbar";

/** The page shows at most this many issues per project. */
const PROJECT_ISSUE_LIMIT = 50;

export type IssuesPanelProps = {
  hostId: string;
  projects: Project[];
  http: {
    getProjectIssues?: (projectId: string) => Promise<ProjectIssues>;
  };
  onBack: () => void;
};

function projectIssueKey(hostId: string, projectId: string) {
  return [hostId, "project_issue", "list", projectId] as const;
}

/**
 * Read-only open issues per project of the active host. Rows only navigate to
 * the forge; selecting or activating one never creates a Braid thread. One
 * project whose forge read fails stays marked unavailable without hiding the
 * others, and a manual refresh re-reads every project. Search, sort and the
 * project filter only rearrange the already-loaded per-project results.
 */
export function IssuesPanel({
  hostId,
  projects,
  http,
  onBack,
}: IssuesPanelProps) {
  const t = useT();
  const queryClient = useQueryClient();
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<SortOrder>(SORT_RECENT);
  const [projectFilter, setProjectFilter] = useState<string>(ALL_PROJECTS);
  const available = typeof http.getProjectIssues === "function";
  const results = useQueries({
    queries: projects.map((project) => ({
      queryKey: projectIssueKey(hostId, project.project_id),
      queryFn: () =>
        http.getProjectIssues?.(project.project_id) as Promise<ProjectIssues>,
      enabled: available,
    })),
  });

  const refresh = () => {
    for (const project of projects) {
      void queryClient.invalidateQueries({
        queryKey: projectIssueKey(hostId, project.project_id),
      });
    }
  };

  const { rendered, noMatches } = buildToolListSections({
    projects,
    results,
    projectFilter,
    search,
    sort,
    limit: PROJECT_ISSUE_LIMIT,
    items: (data) => data.issues,
  });

  return (
    <section
      aria-label={t("Issues")}
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-4"
    >
      <div className="flex items-center gap-2">
        <Button
          size="sm"
          variant="ghost"
          aria-label={t("Back")}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden="true" className="size-4" />
          {t("Back")}
        </Button>
        <h2 className="text-sm font-semibold">{t("Issues")}</h2>
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto"
          disabled={!available}
          onClick={refresh}
        >
          {t("Refresh")}
        </Button>
      </div>

      <ToolListToolbar
        search={search}
        onSearchChange={setSearch}
        sort={sort}
        onSortChange={setSort}
        projectFilter={projectFilter}
        onProjectFilterChange={setProjectFilter}
        projects={projects}
        searchLabel={t("Search issues")}
        sortLabel={t("Sort issues")}
      />

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("Issues are unavailable on this host.")}
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No projects to read.")}
        </p>
      ) : noMatches ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No matching issues.")}
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {rendered.map(({ project, result, data, unavailable, rows }) => {
            return (
              <section
                key={project.project_id}
                aria-label={t("{project} issues", { project: project.name })}
                className="flex flex-col gap-2"
              >
                <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {project.name}
                </h3>
                {unavailable ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Issues are unavailable for this project.")}
                  </p>
                ) : !data || result?.isPending ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Loading…")}
                  </p>
                ) : rows.length > 0 ? (
                  <ul className="flex flex-col gap-2">
                    {rows.map((issue) => (
                      <li key={issue.number}>
                        <article className="flex flex-col gap-1 rounded-md border border-border px-3 py-2">
                          <div className="flex items-center gap-2">
                            {isExternalUrl(issue.url) ? (
                              <a
                                href={issue.url}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
                              >
                                <span className="shrink-0 tabular-nums text-muted-foreground">
                                  #{issue.number}
                                </span>
                                <span className="min-w-0 truncate">
                                  {issue.title}
                                </span>
                                <ExternalLink
                                  aria-hidden="true"
                                  className="size-3 shrink-0 text-muted-foreground"
                                />
                              </a>
                            ) : (
                              <span className="inline-flex min-w-0 items-center gap-1 text-sm font-medium">
                                <span className="shrink-0 tabular-nums text-muted-foreground">
                                  #{issue.number}
                                </span>
                                <span className="min-w-0 truncate">
                                  {issue.title}
                                </span>
                              </span>
                            )}
                          </div>
                          {issue.labels.length > 0 ? (
                            <ul
                              aria-label={t("{title} labels", {
                                title: issue.title,
                              })}
                              className="flex flex-wrap gap-1"
                            >
                              {issue.labels.map((label) => (
                                <li
                                  key={label}
                                  className="rounded-sm bg-surface-raised px-1 text-[10px] text-muted-foreground"
                                >
                                  {label}
                                </li>
                              ))}
                            </ul>
                          ) : null}
                        </article>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("No open issues.")}
                  </p>
                )}
              </section>
            );
          })}
        </div>
      )}
    </section>
  );
}
