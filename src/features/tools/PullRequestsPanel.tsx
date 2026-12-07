import type { Project, ProjectPullRequests } from "@braid/protocol-ts";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ExternalLink } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";

/** The page shows at most this many pull requests per project. */
const PROJECT_PULL_REQUEST_LIMIT = 50;

const ALL_PROJECTS = "all";
const SORT_RECENT = "recent";
const SORT_TITLE = "title";

type SortOrder = typeof SORT_RECENT | typeof SORT_TITLE;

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

/** Only a web address becomes a navigable external link. */
function isExternalUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "http:" || parsed.protocol === "https:";
  } catch {
    return false;
  }
}

function projectPullRequestKey(hostId: string, projectId: string) {
  return [hostId, "project_pull_request", "list", projectId] as const;
}

/** Shared toolbar control frame so the native pickers match the page. */
const PICKER_CLASS =
  "h-8 rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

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

  const needle = search.trim().toLocaleLowerCase();
  const visibleProjects =
    projectFilter === ALL_PROJECTS
      ? projects
      : projects.filter((project) => project.project_id === projectFilter);

  const sections = visibleProjects.map((project) => {
    const index = projects.indexOf(project);
    const result = results[index];
    const data = result?.data;
    const unavailable = result?.isError === true || data?.unavailable === true;
    const loaded = data?.pull_requests.slice(0, PROJECT_PULL_REQUEST_LIMIT);
    const matched = (loaded ?? []).filter((pullRequest) =>
      needle === ""
        ? true
        : pullRequest.title.toLocaleLowerCase().includes(needle),
    );
    const rows =
      sort === SORT_TITLE
        ? [...matched].sort((left, right) =>
            left.title
              .toLocaleLowerCase()
              .localeCompare(right.title.toLocaleLowerCase()),
          )
        : matched;
    return { project, result, data, unavailable, rows };
  });

  const matchedTotal = sections.reduce(
    (count, section) => count + section.rows.length,
    0,
  );
  const loadedTotal = sections.reduce(
    (count, section) => count + (section.data?.pull_requests.length ?? 0),
    0,
  );
  const anyPending = sections.some(
    (section) => !section.data && !section.unavailable,
  );
  const anyUnavailable = sections.some((section) => section.unavailable);
  // Rows existed in the active scope but every one was filtered out, so the
  // page reports one result instead of empty sections. A project that simply
  // has no rows keeps its own empty sentence.
  const noMatches =
    loadedTotal > 0 && matchedTotal === 0 && !anyPending && !anyUnavailable;
  const rendered = sections.filter(
    (section) =>
      section.unavailable || needle === "" || section.rows.length > 0,
  );

  return (
    <section
      aria-label="Pull requests"
      className="flex h-full min-h-0 flex-col overflow-y-auto bg-background p-4"
    >
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" aria-label="Back" onClick={onBack}>
          <ArrowLeft aria-hidden="true" className="size-4" />
          Back
        </Button>
        <h2 className="text-sm font-semibold">Pull requests</h2>
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto"
          disabled={!available}
          onClick={refresh}
        >
          Refresh
        </Button>
      </div>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        <Input
          type="search"
          aria-label="Search pull requests"
          placeholder="Search titles…"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          autoComplete="off"
          className="h-8 min-w-40 flex-1 text-xs"
        />
        <select
          aria-label="Sort pull requests"
          className={PICKER_CLASS}
          value={sort}
          onChange={(event) => setSort(event.target.value as SortOrder)}
        >
          <option value={SORT_RECENT}>Recent</option>
          <option value={SORT_TITLE}>Title</option>
        </select>
        <select
          aria-label="Filter projects"
          className={PICKER_CLASS}
          value={projectFilter}
          onChange={(event) => setProjectFilter(event.target.value)}
        >
          <option value={ALL_PROJECTS}>All projects</option>
          {projects.map((project) => (
            <option key={project.project_id} value={project.project_id}>
              {project.name}
            </option>
          ))}
        </select>
      </div>

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          Pull requests are unavailable on this host.
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          No projects to read.
        </p>
      ) : noMatches ? (
        <p className="mt-4 text-sm text-muted-foreground">
          No matching pull requests.
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {rendered.map(({ project, result, data, unavailable, rows }) => {
            return (
              <section
                key={project.project_id}
                aria-label={`${project.name} pull requests`}
                className="flex flex-col gap-2"
              >
                <h3 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
                  {project.name}
                </h3>
                {unavailable ? (
                  <p className="text-sm text-muted-foreground">
                    Pull requests are unavailable for this project.
                  </p>
                ) : !data || result?.isPending ? (
                  <p className="text-sm text-muted-foreground">Loading…</p>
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
                    No open pull requests.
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
