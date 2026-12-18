import type {
  HostAccessScopeDefaults,
  PathPreflightResult,
  QuickPresetDir,
} from "@braid/protocol-ts";
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AccessScopeSettings } from "../features/hosts/AccessScopeSettings";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { makeHostDescriptor } from "./host-fixtures";

function defaultsFixture(
  overrides: Partial<HostAccessScopeDefaults> = {},
): HostAccessScopeDefaults {
  return {
    grants: [
      {
        canonical_path: "/Users/me/projects/data",
        is_directory: true,
        access_mode: "read_only",
      },
    ],
    capabilities: [],
    revision: 3,
    locked: false,
    ...overrides,
  };
}

function preflightResult(
  path: string,
  overrides: Partial<PathPreflightResult> = {},
): PathPreflightResult {
  return {
    requested_path: path,
    canonical_path: path,
    allowed: true,
    is_directory: true,
    rule: "grantable",
    reason: null,
    ...overrides,
  };
}

const PRESETS: QuickPresetDir[] = [
  {
    preset_id: "preset-docs",
    label: "Docs",
    path: "/Users/me/Documents",
    exists: true,
  },
  {
    preset_id: "preset-secret",
    label: "Secret",
    path: "/Users/me/secret",
    exists: true,
  },
];

describe("Settings Access Scope category", () => {
  it("renders the Access Scope panel and its defaults inside the dialog", () => {
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="access"
        descriptor={makeHostDescriptor()}
        hostAccessDefaults={defaultsFixture({
          capabilities: ["git"],
        })}
        quickPresets={PRESETS}
        onPreflightPath={vi.fn(async (path) => preflightResult(path))}
        onUpdateHostAccessDefaults={vi.fn()}
      />,
    );

    expect(
      screen.getByRole("heading", { level: 2, name: "Access Scope" }),
    ).toBeInTheDocument();
    const panel = screen.getByTestId("access-scope-settings");
    expect(within(panel).getByText("Authorized Paths (1)")).toBeInTheDocument();
    expect(
      within(panel).getByText("New session workspace"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("switch", { name: "Git & GitHub CLI" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("renders empty defaults inside the dialog without handlers", () => {
    render(
      <HostSettingsDialog
        open
        onClose={vi.fn()}
        initialCategory="access"
        descriptor={makeHostDescriptor()}
      />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(
      within(panel).getByText("Restricted to this session workspace only."),
    ).toBeInTheDocument();
    expect(within(panel).getAllByRole("switch")).toHaveLength(10);
    expect(
      within(panel).getByRole("button", { name: "Save as default" }),
    ).toBeDisabled();
  });
});

describe("AccessScopeSettings panel", () => {
  it("renders all ten capability switches and the escape-hatch note", () => {
    render(<AccessScopeSettings defaults={defaultsFixture()} />);
    const panel = screen.getByTestId("access-scope-settings");
    expect(within(panel).getAllByRole("switch")).toHaveLength(10);
    expect(
      within(panel).getByRole("switch", { name: "Signing & Keys" }),
    ).toBeInTheDocument();
    expect(within(panel).getAllByText("High risk")).toHaveLength(3);
    for (const id of ["automation", "cloud", "global_install"]) {
      expect(
        within(panel).getByTestId(`access-scope-risk-${id}`),
      ).toHaveTextContent("High risk");
    }
    expect(
      within(panel).getByText(
        "Workspace isolation escape hatch (single session)",
      ),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Single-session only")).toBeInTheDocument();
    expect(within(panel).getByText("RW · inherent")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    ).toHaveTextContent("RO");
    expect(
      within(panel).getByTitle("/Users/me/projects/data"),
    ).toHaveTextContent("~/projects/data");
  });

  it("normalizes legacy capability ids in defaults and edits the new ids", async () => {
    const onUpdate = vi.fn(async () => ({
      ok: true as const,
      defaults: defaultsFixture({
        grants: [
          {
            canonical_path: "/Users/me/projects/data",
            is_directory: true,
            access_mode: "read_only" as const,
          },
        ],
        capabilities: ["signing", "dev_tools"],
        revision: 4,
      }),
    }));
    render(
      <AccessScopeSettings
        defaults={defaultsFixture({
          capabilities: ["ssh_agent", "dev_caches"],
        })}
        onUpdate={onUpdate}
      />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(
      within(panel).getByRole("switch", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(panel).getByRole("switch", { name: "Development Tools" }),
    ).toHaveAttribute("aria-checked", "true");

    fireEvent.click(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save as default" }),
    );
    await waitFor(() =>
      expect(onUpdate).toHaveBeenCalledWith({
        grants: [
          {
            canonical_path: "/Users/me/projects/data",
            is_directory: true,
            access_mode: "read_only",
          },
        ],
        capabilities: ["signing", "terminal", "dev_tools"],
        expectedRevision: 3,
      }),
    );
  });

  it("treats legacy capability ids as clean without showing unsaved changes", () => {
    const onUpdate = vi.fn(async () => ({
      ok: true as const,
      defaults: defaultsFixture({
        capabilities: ["signing", "dev_tools"],
        revision: 4,
      }),
    }));
    const { rerender } = render(
      <AccessScopeSettings
        defaults={defaultsFixture({
          capabilities: ["ssh_agent", "dev_caches"],
        })}
        onUpdate={onUpdate}
      />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
    expect(
      within(panel).queryByText("Unsaved changes"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save as default" }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("button", { name: "Discard" }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("switch", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      within(panel).getByRole("switch", { name: "Development Tools" }),
    ).toHaveAttribute("aria-checked", "true");

    const normalizedNext = defaultsFixture({
      capabilities: ["signing", "dev_tools"],
      revision: 4,
    });
    rerender(
      <AccessScopeSettings defaults={normalizedNext} onUpdate={onUpdate} />,
    );
    expect(
      within(panel).queryByTestId("access-scope-conflict"),
    ).not.toBeInTheDocument();
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save as default" }),
    ).toBeDisabled();
    expect(onUpdate).not.toHaveBeenCalled();
  });

  it("toggles path mode and capability, saves with expectedRevision, and reports saved", async () => {
    const onUpdate = vi.fn(async () => ({
      ok: true as const,
      defaults: defaultsFixture({
        grants: [
          {
            canonical_path: "/Users/me/projects/data",
            is_directory: true,
            access_mode: "read_write" as const,
          },
        ],
        capabilities: ["terminal" as const],
        revision: 4,
      }),
    }));
    render(
      <AccessScopeSettings defaults={defaultsFixture()} onUpdate={onUpdate} />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
    const save = within(panel).getByRole("button", {
      name: "Save as default",
    });
    expect(save).toBeDisabled();

    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    expect(within(panel).getByText("Unsaved changes")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    ).toHaveTextContent("RW");

    fireEvent.click(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    );
    expect(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(save).toBeEnabled();

    fireEvent.click(save);
    await waitFor(() =>
      expect(onUpdate).toHaveBeenCalledWith({
        grants: [
          {
            canonical_path: "/Users/me/projects/data",
            is_directory: true,
            access_mode: "read_write",
          },
        ],
        capabilities: ["terminal"],
        expectedRevision: 3,
      }),
    );
    await waitFor(() =>
      expect(within(panel).getByText("All changes saved")).toBeInTheDocument(),
    );
    expect(within(panel).getByText("Saved")).toBeInTheDocument();
    expect(save).toBeDisabled();
  });

  it("discards draft edits back to the saved defaults", () => {
    render(<AccessScopeSettings defaults={defaultsFixture()} />);
    const panel = screen.getByTestId("access-scope-settings");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    fireEvent.click(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    );
    expect(within(panel).getByText("Unsaved changes")).toBeInTheDocument();

    fireEvent.click(within(panel).getByRole("button", { name: "Discard" }));
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    ).toHaveTextContent("RO");
    expect(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    ).toHaveAttribute("aria-checked", "false");
  });

  it("shows conflict bar, overwrites with the latest revision, and preserves edits", async () => {
    const latest = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/other",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: ["git"],
      revision: 5,
    });
    const onUpdate = vi
      .fn()
      .mockResolvedValueOnce({
        ok: false as const,
        error: "host access scope defaults conflict: current revision 5",
        conflict: true,
        latest,
      })
      .mockResolvedValueOnce({
        ok: true as const,
        defaults: defaultsFixture({
          grants: [
            {
              canonical_path: "/Users/me/projects/data",
              is_directory: true,
              access_mode: "read_write",
            },
          ],
          capabilities: ["terminal", "git"],
          revision: 6,
        }),
      });
    render(
      <AccessScopeSettings defaults={defaultsFixture()} onUpdate={onUpdate} />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    fireEvent.click(
      within(panel).getByRole("switch", { name: "Terminal Access" }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save as default" }),
    );

    const conflict = await within(panel).findByTestId("access-scope-conflict");
    expect(
      within(conflict).getByText(
        "Defaults were updated in another session (revision 5)",
      ),
    ).toBeInTheDocument();
    expect(
      within(conflict).getByRole("button", {
        name: "Refresh latest (discard draft)",
      }),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", { name: "Save as default" }),
    ).toBeDisabled();

    fireEvent.click(
      within(conflict).getByRole("button", { name: "Overwrite and save" }),
    );
    await waitFor(() => expect(onUpdate).toHaveBeenCalledTimes(2));
    expect(onUpdate).toHaveBeenLastCalledWith({
      grants: [
        {
          canonical_path: "/Users/me/projects/data",
          is_directory: true,
          access_mode: "read_write",
        },
      ],
      capabilities: ["terminal"],
      expectedRevision: 5,
    });
    await waitFor(() =>
      expect(
        within(panel).queryByTestId("access-scope-conflict"),
      ).not.toBeInTheDocument(),
    );
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
  });

  it("refreshes latest defaults and discards the draft from the conflict bar", async () => {
    const latest = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/other",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      capabilities: ["git"],
      revision: 5,
    });
    const onUpdate = vi.fn(async () => ({
      ok: false as const,
      error: "host access scope defaults conflict: current revision 5",
      conflict: true,
      latest,
    }));
    render(
      <AccessScopeSettings defaults={defaultsFixture()} onUpdate={onUpdate} />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save as default" }),
    );
    const conflict = await within(panel).findByTestId("access-scope-conflict");
    fireEvent.click(
      within(conflict).getByRole("button", {
        name: "Refresh latest (discard draft)",
      }),
    );
    await waitFor(() =>
      expect(
        within(panel).queryByTestId("access-scope-conflict"),
      ).not.toBeInTheDocument(),
    );
    expect(within(panel).getByTitle("/Users/me/other")).toBeInTheDocument();
    expect(
      within(panel).queryByTitle("/Users/me/projects/data"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByRole("switch", { name: "Git & GitHub CLI" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(within(panel).getByText("All changes saved")).toBeInTheDocument();
  });

  it("shows a retryable error bar when a non-conflict save fails", async () => {
    const onUpdate = vi
      .fn()
      .mockResolvedValueOnce({
        ok: false as const,
        error: "network unavailable",
        conflict: false,
      })
      .mockResolvedValueOnce({
        ok: true as const,
        defaults: defaultsFixture({
          grants: [
            {
              canonical_path: "/Users/me/projects/data",
              is_directory: true,
              access_mode: "read_write",
            },
          ],
          revision: 4,
        }),
      });
    render(
      <AccessScopeSettings defaults={defaultsFixture()} onUpdate={onUpdate} />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save as default" }),
    );
    const error = await within(panel).findByTestId("access-scope-save-error");
    expect(
      within(error).getByText("Save failed, changes not applied"),
    ).toBeInTheDocument();
    expect(within(error).getByText("network unavailable")).toBeInTheDocument();
    const retry = within(panel).getByRole("button", { name: "Retry save" });
    expect(retry).toBeEnabled();
    fireEvent.click(retry);
    await waitFor(() => expect(onUpdate).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(within(panel).getByText("All changes saved")).toBeInTheDocument(),
    );
  });

  it("adds a path through the modal and preflight, ignoring duplicates and showing blocked errors", async () => {
    const onPreflightPath = vi.fn(async (path: string) => {
      if (path === "/Users/me/secret") {
        return preflightResult(path, {
          canonical_path: null,
          allowed: false,
          rule: "blocked",
          reason: "Denied by host policy",
        });
      }
      return preflightResult(path);
    });
    render(
      <AccessScopeSettings
        defaults={defaultsFixture({ grants: [] })}
        quickPresets={PRESETS}
        onPreflightPath={onPreflightPath}
      />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(
      within(panel).getByText("Restricted to this session workspace only."),
    ).toBeInTheDocument();

    fireEvent.click(within(panel).getByRole("button", { name: "+ Add paths" }));
    const dialog = screen.getByRole("dialog", { name: "Authorized Paths" });
    expect(
      within(dialog).queryByText("Session Capabilities"),
    ).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("switch")).not.toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: "Signing & Keys" }),
    ).not.toBeInTheDocument();
    expect(
      within(dialog).getByText(
        "paths authorized · Save as default to apply to new sessions",
      ),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Docs/ }));
    await waitFor(() =>
      expect(onPreflightPath).toHaveBeenCalledWith("/Users/me/Documents"),
    );
    await waitFor(() =>
      expect(
        within(panel).getAllByTestId("access-scope-path-row"),
      ).toHaveLength(1),
    );
    expect(within(panel).getByTitle("/Users/me/Documents")).toBeInTheDocument();
    expect(within(panel).getByText("Authorized Paths (1)")).toBeInTheDocument();

    // Clicking the blocked preset reports the preflight reason inline.
    fireEvent.click(screen.getByRole("button", { name: /Secret/ }));
    const addError = await within(panel).findByTestId("access-scope-add-error");
    expect(addError).toHaveTextContent("Denied by host policy");
    expect(within(panel).getAllByTestId("access-scope-path-row")).toHaveLength(
      1,
    );

    fireEvent.click(
      screen.getByRole("button", {
        name: "Done",
      }),
    );
  });

  it("shows locked state and disables every control", () => {
    render(
      <AccessScopeSettings
        defaults={defaultsFixture({
          capabilities: ["git"],
          locked: true,
        })}
        onUpdate={vi.fn()}
        onPreflightPath={vi.fn()}
      />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    expect(
      within(panel).getByText(
        "Defaults are managed by host policy and read-only",
      ),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("Managed by host policy · Read-only"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("button", {
        name: "Revoke /Users/me/projects/data",
      }),
    ).toBeDisabled();
    expect(
      within(panel).getByRole("button", { name: "+ Add paths" }),
    ).toBeDisabled();
    for (const toggle of within(panel).getAllByRole("switch")) {
      expect(toggle).toBeDisabled();
    }
    expect(
      within(panel).queryByRole("button", { name: "Save as default" }),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByRole("switch", { name: "Git & GitHub CLI" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("enters locked state when the host rejects an update as forbidden", async () => {
    const onUpdate = vi.fn(async () => ({
      ok: false as const,
      error: "forbidden: access scope defaults are locked",
      conflict: false,
      forbidden: true,
    }));
    render(
      <AccessScopeSettings defaults={defaultsFixture()} onUpdate={onUpdate} />,
    );
    const panel = screen.getByTestId("access-scope-settings");
    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/data",
      }),
    );
    fireEvent.click(
      within(panel).getByRole("button", { name: "Save as default" }),
    );
    await waitFor(() =>
      expect(
        within(panel).getByTestId("access-scope-locked-banner"),
      ).toBeInTheDocument(),
    );
    for (const toggle of within(panel).getAllByRole("switch")) {
      expect(toggle).toBeDisabled();
    }
    expect(
      within(panel).queryByTestId("access-scope-save-error"),
    ).not.toBeInTheDocument();
  });

  it("syncs the draft when clean defaults arrive with a new revision, and flags conflict when dirty", () => {
    const first = defaultsFixture();
    const { rerender } = render(<AccessScopeSettings defaults={first} />);
    const panel = screen.getByTestId("access-scope-settings");
    expect(
      within(panel).getByTitle("/Users/me/projects/data"),
    ).toBeInTheDocument();

    const cleanNext = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/other",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      revision: 4,
    });
    rerender(<AccessScopeSettings defaults={cleanNext} />);
    expect(within(panel).getByTitle("/Users/me/other")).toBeInTheDocument();

    fireEvent.click(
      within(panel).getByRole("button", {
        name: "Toggle access mode for /Users/me/other",
      }),
    );
    const dirtyNext = defaultsFixture({
      grants: [
        {
          canonical_path: "/Users/me/third",
          is_directory: true,
          access_mode: "read_only",
        },
      ],
      revision: 5,
    });
    rerender(<AccessScopeSettings defaults={dirtyNext} />);
    expect(
      within(panel).getByTestId("access-scope-conflict"),
    ).toBeInTheDocument();
    expect(within(panel).getByTitle("/Users/me/other")).toBeInTheDocument();
  });
});
