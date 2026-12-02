import type { Project, ProjectPullRequests } from "@braid/protocol-ts";
import { useQueries, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ExternalLink } from "lucide-react";
import { Button } from "@/components/ui/button";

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

/**
 * Live open pull requests per project of the active host. One project whose
 * forge read fails stays marked unavailable without hiding the others, and a
 * manual refresh re-reads every project.
 */
export function PullRequestsPanel({
  hostId,
  projects,
  http,
  onBack,
}: PullRequestsPanelProps) {
  const queryClient = useQueryClient();
  const getProjectPullRequests = http.getProjectPullRequests;
  const available = typeof getProjectPullRequests === "function";
  const results = useQueries({
    queries: projects.map((project) => ({
      queryKey: projectPullRequestKey(hostId, project.project_id),
      queryFn: () =>
        getProjectPullRequests?.(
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

      {!available ? (
        <p className="mt-4 text-sm text-muted-foreground">
          Pull requests are unavailable on this host.
        </p>
      ) : projects.length === 0 ? (
        <p className="mt-4 text-sm text-muted-foreground">
          No projects to read.
        </p>
      ) : (
        <div className="mt-4 flex flex-col gap-5">
          {projects.map((project, index) => {
            const result = results[index];
            const data = result?.data;
            const unavailable = result?.isError === true || data?.unavailable;
            const rows = data?.pull_requests.slice(
              0,
              PROJECT_PULL_REQUEST_LIMIT,
            );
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
                ) : !data ? (
                  <p className="text-sm text-muted-foreground">Loading…</p>
                ) : rows && rows.length > 0 ? (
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
