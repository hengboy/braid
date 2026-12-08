/** One runnable entry offered by the command palette. */
export type PaletteItem = {
  id: string;
  label: string;
  group: string;
  keywords?: string[];
  run: () => void | Promise<void>;
};

/** Capability bits that decide which navigation entries exist. */
type PaletteCapabilities = {
  supports_pr_sync?: boolean;
  supports_issue_sync?: boolean;
  supports_pty?: boolean;
};

/** Values the palette is built from; the workbench supplies live rows. */
export type BuildPaletteItemsInput = {
  capabilities?: PaletteCapabilities;
  projects: { project_id: string; name: string }[];
  threads: { thread_id: string; title: string }[];
  hosts?: { hostId: string; displayName: string }[];
  handlers: Record<string, (value?: string) => void>;
};

/**
 * Builds the palette entries from the workbench's current rows and handlers.
 * Each `run` invokes exactly one handler key with its target id, and a key the
 * workbench does not provide is skipped rather than throwing so an older host
 * still opens the palette.
 */
export function buildPaletteItems(
  input: BuildPaletteItemsInput,
): PaletteItem[] {
  const { capabilities, projects, threads, hosts = [], handlers } = input;
  const call = (key: string, value?: string): void => {
    const handler = handlers[key];
    if (handler) {
      handler(value);
    }
  };

  const items: PaletteItem[] = [
    {
      id: "new_thread",
      label: "New thread",
      group: "Actions",
      keywords: ["create", "conversation", "compose"],
      run: () => call("new_thread"),
    },
    {
      id: "add_project",
      label: "Add project",
      group: "Actions",
      keywords: ["register", "folder", "workspace"],
      run: () => call("add_project"),
    },
    {
      id: "open_settings",
      label: "Open settings",
      group: "Actions",
      keywords: ["preferences", "prefs", "configuration"],
      run: () => call("open_settings"),
    },
    {
      id: "open_approvals",
      label: "Open approvals",
      group: "Actions",
      keywords: ["inbox", "pending", "requests"],
      run: () => call("open_approvals"),
    },
    {
      id: "usage",
      label: "Usage",
      group: "Navigate",
      keywords: ["tokens", "cost", "stats"],
      run: () => call("usage"),
    },
  ];

  if (capabilities?.supports_pr_sync === true) {
    items.push({
      id: "pull_requests",
      label: "Pull requests",
      group: "Navigate",
      keywords: ["prs", "pr", "review", "forge"],
      run: () => call("pull_requests"),
    });
  }
  if (capabilities?.supports_issue_sync === true) {
    items.push({
      id: "issues",
      label: "Issues",
      group: "Navigate",
      keywords: ["tickets", "forge", "bugs"],
      run: () => call("issues"),
    });
  }

  items.push(
    {
      id: "open_files",
      label: "Open Files",
      group: "Navigate",
      keywords: ["files", "browse", "tree"],
      run: () => call("open_files"),
    },
    {
      id: "open_diff",
      label: "Open Diff",
      group: "Navigate",
      keywords: ["changes", "patch", "review"],
      run: () => call("open_diff"),
    },
  );

  if (capabilities?.supports_pty === true) {
    items.push({
      id: "open_terminal",
      label: "Open Terminal",
      group: "Navigate",
      keywords: ["shell", "pty", "console"],
      run: () => call("open_terminal"),
    });
  }

  items.push({
    id: "open_quick_actions",
    label: "Open Quick actions",
    group: "Navigate",
    keywords: ["actions", "commands", "scripts"],
    run: () => call("open_quick_actions"),
  });

  for (const project of projects) {
    items.push({
      id: `open_project:${project.project_id}`,
      label: `Open project ${project.name}`,
      group: "Projects",
      run: () => call("open_project", project.project_id),
    });
  }

  for (const thread of threads) {
    items.push({
      id: `open_thread:${thread.thread_id}`,
      label: `Open thread ${thread.title}`,
      group: "Threads",
      run: () => call("open_thread", thread.thread_id),
    });
  }

  for (const host of hosts) {
    items.push({
      id: `switch_host:${host.hostId}`,
      label: `Switch to ${host.displayName}`,
      group: "Hosts",
      run: () => call("switch_host", host.hostId),
    });
  }

  return items;
}
