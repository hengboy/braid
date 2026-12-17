import type { Project, ProjectPullRequests } from "@braid/protocol-ts";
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

/** The page shows at most this many pull requests per project. */
const PROJECT_PULL_REQUEST_LIMIT = 50;

export type PullRequestsPanelProps = {
  hostId: string;
  projects: Project[];
  http: {
    getProjectPullRequests?: (
      projectId: string,
    ) => Promise<ProjectPullRequests>;
  };
  onBack: () => void;
};

function projectPullRequestKey(hostId: string, projectId: string) {
  return [hostId, "project_pull_request", "list", projectId] as const;
}

/**
 * Live open pull requests per project of the active host. One project whose
 * forge read fails stays marked unavailable without hiding the others, and a
 * manual refresh re-reads every project. Search, sort and the project filter
 * only rearrange the already-loaded per-project results.
 */
export function PullRequestsPanel({
  hostId,
  projects,
  http,
  onBack,
}: PullRequestsPanelProps) {
  const t = useT();
  const queryClient = useQueryClient();
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<SortOrder>(SORT_RECENT);
  const [projectFilter, setProjectFilter] = useState<string>(ALL_PROJECTS);
  const available = typeof http.getProjectPullRequests === "function";
  const results = useQueries({
    queries: projects.map((project) => ({
      queryKey: projectPullRequestKey(hostId, project.project_id),
      queryFn: () =>
        http.getProjectPullRequests?.(
          project.project_id,
        ) as Promise<ProjectPullRequests>,
      enabled: available,
    })),
  });

  const refresh = () => {
    for (const project of projects) {
      void queryClient.invalidateQueries({
        queryKey: projectPullRequestKey(hostId, project.project_id),
      });
    }
  };

  const { rendered, noMatches } = buildToolListSections({
    projects,
    results,
    projectFilter,
    search,
    sort,
    limit: PROJECT_PULL_REQUEST_LIMIT,
    items: (data) => data.pull_requests,
  });

  return (
    <section
      aria-label={t("Pull requests")}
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
        <h2 className="text-sm font-semibold">{t("Pull requests")}</h2>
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
        searchLabel={t("Search pull requests")}
        sortLabel={t("Sort pull requests")}
      />

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("Pull requests are unavailable on this host.")}
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No projects to read.")}
        </p>
      ) : noMatches ? (
        <p className="mt-4 text-sm text-muted-foreground">
          {t("No matching pull requests.")}
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {rendered.map(({ project, result, data, unavailable, rows }) => {
            return (
              <section
                key={project.project_id}
                aria-label={t("{project} pull requests", {
                  project: project.name,
                })}
                className="flex flex-col gap-2"
              >
                <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {project.name}
                </h3>
                {unavailable ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Pull requests are unavailable for this project.")}
                  </p>
                ) : !data || result?.isPending ? (
                  <p className="text-sm text-muted-foreground">
                    {t("Loading…")}
                  </p>
                ) : rows.length > 0 ? (
                  <ul className="flex flex-col gap-2">
                    {rows.map((pullRequest) => (
                      <li key={pullRequest.number}>
                        <article className="flex flex-col gap-1 rounded-md border border-border px-3 py-2">
                          <div className="flex items-center gap-2">
                            {isExternalUrl(pullRequest.url) ? (
                              <a
                                href={pullRequest.url}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="inline-flex min-w-0 items-center gap-1 text-sm font-medium hover:underline"
                              >
                                <span className="min-w-0 truncate">
                                  #{pullRequest.number} {pullRequest.title}
                                </span>
                                <ExternalLink
                                  aria-hidden="true"
                                  className="size-3 shrink-0 text-muted-foreground"
                                />
                              </a>
                            ) : (
                              <span className="min-w-0 truncate text-sm font-medium">
                                #{pullRequest.number} {pullRequest.title}
                              </span>
                            )}
                            <span className="ml-auto shrink-0 rounded-sm bg-surface-raised px-1 text-[10px] text-muted-foreground">
                              {pullRequest.state}
                            </span>
                          </div>
                          <p className="text-xs text-muted-foreground">
                            <code>{pullRequest.head_branch}</code>
                            {" → "}
                            <code>{pullRequest.base_branch}</code>
                          </p>
                        </article>
                      </li>
                    ))}
                  </ul>
                ) : (
                  <p className="text-sm text-muted-foreground">
                    {t("No open pull requests.")}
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
