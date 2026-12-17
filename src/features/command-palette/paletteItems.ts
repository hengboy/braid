import { readStoredLanguage, type Translate, translate } from "@/lib/i18n";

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
};

/** Values the palette is built from; the workbench supplies live rows. */
export type BuildPaletteItemsInput = {
  capabilities?: PaletteCapabilities;
  projects: { project_id: string; name: string }[];
  threads: { thread_id: string; title: string }[];
  hosts?: { hostId: string; displayName: string }[];
  handlers: Record<string, (value?: string) => void>;
  t?: Translate;
};

const defaultTranslate: Translate = (source, vars) =>
  translate(readStoredLanguage(), source, vars);

/**
 * Builds the palette entries from the workbench's current rows and handlers.
 * Each `run` invokes exactly one handler key with its target id, and a key the
 * workbench does not provide is skipped rather than throwing so an older host
 * still opens the palette.
 */
export function buildPaletteItems(
  input: BuildPaletteItemsInput,
): PaletteItem[] {
  const {
    capabilities,
    projects,
    threads,
    hosts = [],
    handlers,
    t = defaultTranslate,
  } = input;
  const call = (key: string, value?: string): void => {
    const handler = handlers[key];
    if (handler) {
      handler(value);
    }
  };

  const items: PaletteItem[] = [
    {
      id: "new_thread",
      label: t("New thread"),
      group: t("Actions"),
      keywords: ["create", "conversation", "compose"],
      run: () => call("new_thread"),
    },
    {
      id: "add_project",
      label: t("Add project"),
      group: t("Actions"),
      keywords: ["register", "folder", "workspace"],
      run: () => call("add_project"),
    },
    {
      id: "open_settings",
      label: t("Open settings"),
      group: t("Actions"),
      keywords: ["preferences", "prefs", "configuration"],
      run: () => call("open_settings"),
    },
    {
      id: "usage",
      label: t("Usage"),
      group: t("Navigate"),
      keywords: ["tokens", "cost", "stats"],
      run: () => call("usage"),
    },
  ];

  if (capabilities?.supports_pr_sync === true) {
    items.push({
      id: "pull_requests",
      label: t("Pull requests"),
      group: t("Navigate"),
      keywords: ["prs", "pr", "review", "forge"],
      run: () => call("pull_requests"),
    });
  }
  if (capabilities?.supports_issue_sync === true) {
    items.push({
      id: "issues",
      label: t("Issues"),
      group: t("Navigate"),
      keywords: ["tickets", "forge", "bugs"],
      run: () => call("issues"),
    });
  }

  items.push(
    {
      id: "open_files",
      label: t("Open Files"),
      group: t("Navigate"),
      keywords: ["files", "browse", "tree"],
      run: () => call("open_files"),
    },
    {
      id: "open_diff",
      label: t("Open Diff"),
      group: t("Navigate"),
      keywords: ["changes", "patch", "review"],
      run: () => call("open_diff"),
    },
  );

  for (const project of projects) {
    items.push({
      id: `open_project:${project.project_id}`,
      label: t("Open project {name}", { name: project.name }),
      group: t("Projects"),
      run: () => call("open_project", project.project_id),
    });
  }

  for (const thread of threads) {
    items.push({
      id: `open_thread:${thread.thread_id}`,
      label: t("Open thread {name}", { name: thread.title }),
      group: t("Threads"),
      run: () => call("open_thread", thread.thread_id),
    });
  }

  for (const host of hosts) {
    items.push({
      id: `switch_host:${host.hostId}`,
      label: t("Switch to {name}", { name: host.displayName }),
      group: t("Hosts"),
      run: () => call("switch_host", host.hostId),
    });
  }

  return items;
}
