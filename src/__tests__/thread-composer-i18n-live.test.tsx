import type {
  PathPreflightResult,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { type ReactNode, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AuthorizedPathsModal } from "../features/thread/authorized-paths-modal";
import { Composer } from "../features/thread/Composer";
import { I18nProvider, type Language, useI18n } from "../lib/i18n";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

function LanguageToggle() {
  const { language, setLanguage } = useI18n();
  return (
    <button
      type="button"
      onClick={() => setLanguage(language === "zh" ? "en" : "zh")}
    >
      switch language
    </button>
  );
}

function LanguageHarness({
  initial,
  children,
}: {
  initial: Language;
  children: ReactNode;
}) {
  const [language, setLanguage] = useState<Language>(initial);
  return (
    <I18nProvider language={language} onLanguageChange={setLanguage}>
      <LanguageToggle />
      {children}
    </I18nProvider>
  );
}

function FixedLanguage({
  language,
  children,
}: {
  language: Language;
  children: ReactNode;
}) {
  return <I18nProvider language={language}>{children}</I18nProvider>;
}

const threadFixture: Thread = {
  thread_id: "thread-1",
  project_id: "project-1",
  workspace_id: "ws-1",
  title: "Isolation",
  status: "idle",
  provider: "codex",
  provider_session_id: null,
  model: "gpt-5",
  reasoning_effort: null,
  permission_mode: "full_access",
  interaction_mode: "normal",
  queue_held: false,
  last_event_seq: 0,
  updated_at: 1,
  queued_count: 0,
};

function scopeFixture(): SessionAccessScope {
  return {
    thread_id: "thread-1",
    workspace_root: "/Users/me/worktree",
    isolation_mode: "strict",
    ssh_agent_access: false,
    capabilities: [],
    policy_epoch: 2,
    grants: [
      {
        grant_id: "grant-1",
        canonical_path: "/Users/me/projects/backend",
        is_directory: true,
        access_mode: "read_only",
        scope: "session",
        source: "pre_grant_panel",
        source_turn_id: null,
        policy_epoch: 1,
        created_at: 1,
        updated_at: 1,
      },
    ],
  };
}

async function pause(ms: number): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

describe("live language switching for composer path hints", () => {
  it("re-translates the Access Scope popover defaults status and actions live", async () => {
    render(
      <LanguageHarness initial="zh">
        <Composer
          thread={threadFixture}
          running={false}
          onSubmit={vi.fn()}
          accessScope={scopeFixture()}
          hostAccessDefaults={{
            grants: [
              {
                canonical_path: "/Users/me/projects/backend",
                is_directory: true,
                access_mode: "read_only",
              },
            ],
            capabilities: [],
            revision: 1,
            locked: false,
          }}
          onSetAccessScopeAsDefault={vi.fn()}
        />
      </LanguageHarness>,
    );

    fireEvent.click(screen.getByTestId("composer-access-scope-button"));
    expect(await screen.findByText("继承自默认值")).toBeInTheDocument();
    expect(screen.getByText("设为默认")).toBeInTheDocument();
    expect(screen.getAllByText("仅本次会话").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "switch language" }));

    expect(
      await screen.findByText("Inherited from defaults"),
    ).toBeInTheDocument();
    expect(screen.getByText("Set as default")).toBeInTheDocument();
    expect(screen.getAllByText("This session only").length).toBeGreaterThan(0);
    expect(screen.queryByText("继承自默认值")).not.toBeInTheDocument();
  });

  it("re-translates a local blocked path hint without re-running host preflight", async () => {
    const preflight = vi.fn(
      (_path: string) =>
        new Promise<PathPreflightResult>(() => {
          // Stays pending so the local blocked verdict remains visible.
        }),
    );
    render(
      <LanguageHarness initial="zh">
        <Composer
          thread={threadFixture}
          running={false}
          onSubmit={vi.fn()}
          initialInput={{ text: "open ~/.ssh/id_ed25519" }}
          accessScope={scopeFixture()}
          onPreflightPath={preflight}
        />
      </LanguageHarness>,
    );

    expect(
      await screen.findByText(/凭据存储和私钥已被永久阻止/),
    ).toBeInTheDocument();
    await waitFor(() => expect(preflight).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "switch language" }));

    expect(
      await screen.findByText(
        /Credential stores and private keys are permanently blocked/,
      ),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(/凭据存储和私钥已被永久阻止/),
    ).not.toBeInTheDocument();
    await pause(300);
    expect(preflight).toHaveBeenCalledTimes(1);
  });

  it("re-translates a host preflight failure hint without re-running preflight", async () => {
    const preflight = vi
      .fn<(path: string) => Promise<PathPreflightResult>>()
      .mockRejectedValue(new Error("offline"));
    render(
      <LanguageHarness initial="en">
        <Composer
          thread={threadFixture}
          running={false}
          onSubmit={vi.fn()}
          initialInput={{ text: "open /Users/me/notes/spec.md" }}
          accessScope={scopeFixture()}
          onPreflightPath={preflight}
        />
      </LanguageHarness>,
    );

    expect(
      await screen.findByText(/Host preflight failed/),
    ).toBeInTheDocument();
    await waitFor(() => expect(preflight).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByRole("button", { name: "switch language" }));

    expect(await screen.findByText(/主机预检失败/)).toBeInTheDocument();
    expect(screen.queryByText(/Host preflight failed/)).not.toBeInTheDocument();
    await pause(300);
    expect(preflight).toHaveBeenCalledTimes(1);
  });

  it("re-translates modal local blocked and already reasons live", async () => {
    const modal = (
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={scopeFixture().grants}
        sshAgentAccess={false}
        workspaceRoot="/Users/me/worktree"
      />
    );
    const view = render(<FixedLanguage language="en">{modal}</FixedLanguage>);
    const input = screen.getByRole("textbox", { name: "Custom path" });

    fireEvent.change(input, { target: { value: "~/.ssh/id_ed25519" } });
    expect(
      await screen.findByText(
        "Blocked by host policy: Credential stores and private keys are permanently blocked.",
      ),
    ).toBeInTheDocument();

    view.rerender(<FixedLanguage language="zh">{modal}</FixedLanguage>);
    expect(
      await screen.findByText("被主机策略阻止：凭据存储和私钥已被永久阻止。"),
    ).toBeInTheDocument();
    expect(
      screen.queryByText(
        "Blocked by host policy: Credential stores and private keys are permanently blocked.",
      ),
    ).not.toBeInTheDocument();

    view.rerender(<FixedLanguage language="en">{modal}</FixedLanguage>);
    expect(
      await screen.findByText(
        "Blocked by host policy: Credential stores and private keys are permanently blocked.",
      ),
    ).toBeInTheDocument();

    fireEvent.change(screen.getByRole("textbox", { name: "Custom path" }), {
      target: { value: "/Users/me/projects/backend/src/main.rs" },
    });
    expect(
      await screen.findByText("Already in the current session scope."),
    ).toBeInTheDocument();
    view.rerender(<FixedLanguage language="zh">{modal}</FixedLanguage>);
    expect(await screen.findByText("已在当前会话范围内。")).toBeInTheDocument();
  });

  it("keeps a host preflight success reason verbatim across language switches", async () => {
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "Blocked by host policy",
      }),
    );
    const modal = (
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[]}
        sshAgentAccess={false}
        workspaceRoot={null}
        onPreflightPath={preflight}
      />
    );
    const view = render(<FixedLanguage language="en">{modal}</FixedLanguage>);
    const input = screen.getByRole("textbox", { name: "Custom path" });
    fireEvent.change(input, { target: { value: "/Users/me/blocked" } });

    expect(
      await screen.findByText(
        "Blocked by host policy: Blocked by host policy",
        undefined,
        {
          timeout: 2000,
        },
      ),
    ).toBeInTheDocument();
    expect(preflight).toHaveBeenCalledTimes(1);

    view.rerender(<FixedLanguage language="zh">{modal}</FixedLanguage>);
    expect(
      await screen.findByText("被主机策略阻止：Blocked by host policy"),
    ).toBeInTheDocument();
    await pause(300);
    expect(preflight).toHaveBeenCalledTimes(1);
  });
});
