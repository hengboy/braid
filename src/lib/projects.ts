import { NO_PROJECT_ID } from "@braid/client-runtime";
import type { Project } from "@braid/protocol-ts";

/**
 * Display label for a project id.
 *
 * Every host-facing key that may name a project resolves its title here, so the
 * hidden No Project space and an id with no loaded project row read the same
 * way on the usage page and in the sidebar search results.
 */
export function projectLabel(
  projectId: string,
  projects: Project[],
  noProjectLabel = "No Project",
): string {
  if (projectId === NO_PROJECT_ID) {
    return noProjectLabel;
  }
  return (
    projects.find((project) => project.project_id === projectId)?.name ??
    projectId
  );
}
