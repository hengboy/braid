import type { Project } from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { projectLabel } from "@/lib/projects";

function project(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/workspaces/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

describe("projectLabel", () => {
  it("resolves a loaded project by id", () => {
    expect(projectLabel("p1", [project("p1", "Alpha")])).toBe("Alpha");
  });

  it("names the hidden space and falls back to the raw id", () => {
    expect(projectLabel("no-project", [])).toBe("No Project");
    expect(projectLabel("missing", [])).toBe("missing");
  });

  it("keeps a caller-supplied No Project label", () => {
    expect(projectLabel("no-project", [], "No project")).toBe("No project");
  });
});
