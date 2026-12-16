import { createBraidStore } from "@braid/client-runtime";
import type { Project } from "@braid/protocol-ts";
import { act, render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { useBraidSlice } from "../app/use-braid-slice";

function project(projectId: string): Project {
  return {
    project_id: projectId,
    name: projectId,
    root_path: `/repo/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

describe("useBraidSlice", () => {
  it("isolates a subscriber from unrelated host and slice updates", () => {
    const store = createBraidStore();
    let renders = 0;
    function Projects() {
      renders += 1;
      const projects = useBraidSlice(
        store,
        (state) => state.hosts.hostA?.projects,
      );
      return <span data-testid="projects">{projects?.length ?? 0}</span>;
    }
    render(<Projects />);
    expect(renders).toBe(1);

    act(() => {
      store.setProjects("hostB", [project("other-host")]);
    });
    expect(renders).toBe(1);
    expect(screen.getByTestId("projects")).toHaveTextContent("0");

    act(() => {
      store.setProjects("hostA", [project("p1")]);
    });
    expect(renders).toBe(2);
    expect(screen.getByTestId("projects")).toHaveTextContent("1");

    act(() => {
      store.setPreferences({ layout: { sidebarCollapsed: true } });
    });
    expect(renders).toBe(2);
  });

  it("keeps a derived selector snapshot stable when equality treats it as unchanged", () => {
    const store = createBraidStore();
    store.setProjects("hostA", [project("p1")]);
    let renders = 0;
    function ProjectIds() {
      renders += 1;
      const ids = useBraidSlice(store, (state) =>
        (state.hosts.hostA?.projects ?? [])
          .map((item) => item.project_id)
          .join(","),
      );
      return <span data-testid="ids">{ids || "none"}</span>;
    }
    render(<ProjectIds />);
    expect(renders).toBe(1);
    expect(screen.getByTestId("ids")).toHaveTextContent("p1");

    act(() => {
      store.setProjects("hostA", [project("p1")]);
    });
    expect(renders).toBe(1);

    act(() => {
      store.setProjects("hostA", [project("p1"), project("p2")]);
    });
    expect(renders).toBe(2);
    expect(screen.getByTestId("ids")).toHaveTextContent("p1,p2");
  });
});
