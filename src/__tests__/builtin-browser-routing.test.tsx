import type {
  OpenPreviewResponse,
  Project,
  ProjectIssues,
  ProjectPullRequests,
} from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import { SessionLinkProvider } from "../components/agentic/session-link-context";
import type { ReviewClient } from "../features/review/DiffViewer";
import type { FilesSource } from "../features/review/FilesPanel";
import type { WorkbenchTab } from "../features/review/tabs";
import { WorkbenchPanel } from "../features/review/WorkbenchPanel";
import { IssuesPanel } from "../features/tools/IssuesPanel";
import { PullRequestsPanel } from "../features/tools/PullRequestsPanel";
import type { ToolHttp } from "../features/tools/toolSession";
import { I18nProvider } from "../lib/i18n";

const PROJECT: Project = {
  project_id: "proj-1",
  name: "Alpha",
  root_path: "/work/alpha",
  default_branch: "main",
  created_at: 1,
  updated_at: 1,
};

function previewResponse(): OpenPreviewResponse {
  return {
    url: "http://127.0.0.1:4321/preview/tok/index.html",
    origin: "http://127.0.0.1:4321",
    port: 4321,
  };
}

function htmlFileTab(): WorkbenchTab {
  return {
    id: "file:workspace:ws-1:index.html",
    kind: "file",
    scope: "workspace",
    scopeId: "ws-1",
    path: "index.html",
    title: "index.html",
  };
}

function filesSource(overrides: Partial<FilesSource> = {}): FilesSource {
  return {
    root: "/work/alpha",
    list: vi.fn(async () => ({
      current_path: "/work/alpha",
      parent_path: null,
      roots: ["/work/alpha"],
      entries: [],
    })),
    read: vi.fn(
      async () => new Blob(["<h1>Hello</h1>"], { type: "text/html" }),
    ),
    ...overrides,
  };
}

function renderPanel(node: ReactNode) {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>
      <I18nProvider language="en">{node}</I18nProvider>
    </QueryClientProvider>,
  );
}

function clickPrevented(element: Element): boolean {
  let prevented = false;
  const observer = (event: Event) => {
    prevented = event.defaultPrevented;
    event.preventDefault();
  };
  window.addEventListener("click", observer, { once: true });
  try {
    fireEvent.click(element);
  } finally {
    window.removeEventListener("click", observer);
  }
  return prevented;
}

describe("built-in browser preview routes", () => {
  it("previews an HTML file tab through the host preview and browser opener", async () => {
    const user = userEvent.setup();
    const response = previewResponse();
    const preview = vi.fn(async () => response);
    const onOpenBrowserUrl = vi.fn(() => true);
    const tab = htmlFileTab();
    const client = { http: {} } as ReviewClient;

    render(
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[tab]}
          activeTabId={tab.id}
          client={client}
          files={filesSource({ preview })}
          onOpenBrowserUrl={onOpenBrowserUrl}
        />
      </I18nProvider>,
    );

    const button = await screen.findByRole("button", {
      name: "Preview in Browser",
    });
    await user.click(button);
    await waitFor(() => expect(preview).toHaveBeenCalledWith("index.html"));
    await waitFor(() =>
      expect(onOpenBrowserUrl).toHaveBeenCalledWith(response.url),
    );
  });

  it("reports a rejected preview request instead of silently failing", async () => {
    const user = userEvent.setup();
    const preview = vi.fn(async () => {
      throw new Error("preview failed");
    });
    const tab = htmlFileTab();
    const client = { http: {} } as ReviewClient;

    render(
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[tab]}
          activeTabId={tab.id}
          client={client}
          files={filesSource({ preview })}
          onOpenBrowserUrl={vi.fn(() => true)}
        />
      </I18nProvider>,
    );

    await user.click(
      await screen.findByRole("button", { name: "Preview in Browser" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Could not open preview in the built-in browser.",
    );
  });

  it("keeps the active-content explanation when no preview opener is wired", async () => {
    const tab = htmlFileTab();
    const client = { http: {} } as ReviewClient;

    render(
      <I18nProvider language="en">
        <WorkbenchPanel
          open
          tabs={[tab]}
          activeTabId={tab.id}
          client={client}
          files={filesSource()}
        />
      </I18nProvider>,
    );

    expect(
      await screen.findByText("Active content is not previewed."),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Preview in Browser" }),
    ).toBeNull();
  });

  it("routes pull-request links through the session link opener and keeps the _blank fallback", async () => {
    const url = "https://github.com/acme/alpha/pull/1";
    const http: ToolHttp = {
      getProjectPullRequests: vi.fn(async (projectId: string) => {
        const data: ProjectPullRequests = {
          project_id: projectId,
          unavailable: false,
          pull_requests: [
            {
              number: 1,
              title: "Fix the widget",
              state: "open",
              head_branch: "fix/widget",
              base_branch: "main",
              url,
            },
          ],
        };
        return data;
      }),
    };
    const opener = vi.fn(() => true);

    const withProvider = renderPanel(
      <SessionLinkProvider value={opener}>
        <PullRequestsPanel
          hostId="local-host"
          projects={[PROJECT]}
          http={http}
          onBack={() => undefined}
        />
      </SessionLinkProvider>,
    );
    const link = await screen.findByRole("link", { name: /Fix the widget/ });
    expect(link).not.toHaveAttribute("target");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(clickPrevented(link)).toBe(true);
    expect(opener).toHaveBeenCalledWith(url);

    const middle = new MouseEvent("auxclick", {
      bubbles: true,
      cancelable: true,
      button: 1,
    });
    fireEvent(link, middle);
    expect(middle.defaultPrevented).toBe(true);
    expect(opener).toHaveBeenCalledTimes(2);
    withProvider.unmount();

    renderPanel(
      <PullRequestsPanel
        hostId="local-host"
        projects={[PROJECT]}
        http={http}
        onBack={() => undefined}
      />,
    );
    const fallback = await screen.findByRole("link", {
      name: /Fix the widget/,
    });
    expect(fallback).toHaveAttribute("target", "_blank");
    expect(fallback).toHaveAttribute("rel", "noopener noreferrer");
  });

  it("routes issue links through the session link opener and keeps the _blank fallback", async () => {
    const url = "https://github.com/acme/alpha/issues/7";
    const http: ToolHttp = {
      getProjectIssues: vi.fn(async (projectId: string) => {
        const data: ProjectIssues = {
          project_id: projectId,
          unavailable: false,
          issues: [
            {
              number: 7,
              title: "Crash on launch",
              labels: ["bug"],
              url,
            },
          ],
        };
        return data;
      }),
    };
    const opener = vi.fn(() => true);

    const withProvider = renderPanel(
      <SessionLinkProvider value={opener}>
        <IssuesPanel
          hostId="local-host"
          projects={[PROJECT]}
          http={http}
          onBack={() => undefined}
        />
      </SessionLinkProvider>,
    );
    const link = await screen.findByRole("link", {
      name: /Crash on launch/,
    });
    expect(link).not.toHaveAttribute("target");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(clickPrevented(link)).toBe(true);
    expect(opener).toHaveBeenCalledWith(url);
    withProvider.unmount();

    renderPanel(
      <IssuesPanel
        hostId="local-host"
        projects={[PROJECT]}
        http={http}
        onBack={() => undefined}
      />,
    );
    const fallback = await screen.findByRole("link", {
      name: /Crash on launch/,
    });
    expect(fallback).toHaveAttribute("target", "_blank");
    expect(fallback).toHaveAttribute("rel", "noopener noreferrer");
  });
});
