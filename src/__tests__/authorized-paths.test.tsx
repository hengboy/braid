import type {
  PathPreflightResult,
  QuickPresetDir,
  SessionAccessScope,
  Thread,
} from "@braid/protocol-ts";
import {
  cleanup,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApprovalCard } from "../components/agentic/approval-card";
import { AccessScopeSection } from "../features/thread/AccessScopeSection";
import {
  detectAbsolutePaths,
  isTranslatablePathReason,
  localPathVerdict,
  reconcilePreflightWithScope,
  verdictFromPreflight,
} from "../features/thread/authorized-paths";
import { AuthorizedPathsModal } from "../features/thread/authorized-paths-modal";
import { Composer } from "../features/thread/Composer";
import {
  normalizeSessionCapabilities,
  scopeSessionCapabilities,
} from "../features/thread/sessionCapabilities";
import { makeHostDescriptor } from "./host-fixtures";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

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

function scopeFixture(
  overrides: Partial<SessionAccessScope> = {},
): SessionAccessScope {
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
      {
        grant_id: "grant-2",
        canonical_path: "/Users/me/Documents/API-Specs",
        is_directory: true,
        access_mode: "read_write",
        scope: "session",
        source: "user_template",
        source_turn_id: null,
        policy_epoch: 2,
        created_at: 2,
        updated_at: 2,
      },
    ],
    ...overrides,
  };
}

describe("authorized paths", () => {
  it("detects absolute and ~ paths and classifies them locally", () => {
    const tokens = detectAbsolutePaths(
      "请读取 /Users/me/notes/spec.md 和 ~/.ssh/id_ed25519，以及 /Users/me/notes/spec.md",
    );
    expect(tokens).toEqual(["/Users/me/notes/spec.md", "~/.ssh/id_ed25519"]);
    expect(
      localPathVerdict(
        "/Users/me/notes/spec.md",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("grantable");
    expect(
      localPathVerdict(
        "~/.ssh/id_ed25519",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("blocked");
    expect(
      localPathVerdict(
        "/Users/me/projects/backend/src/main.rs",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(detectAbsolutePaths("see https://host.example/foo/bar now")).toEqual(
      [],
    );
    expect(
      detectAbsolutePaths(
        "use @skill:worker and @command:review on /Users/me/notes/spec.md",
      ),
    ).toEqual(["/Users/me/notes/spec.md"]);
    expect(
      localPathVerdict("~/.braid", scopeFixture().grants, "/Users/me/worktree")
        .verdict,
    ).toBe("blocked");
    expect(
      localPathVerdict(
        "~/.braid/tools/x",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("blocked");
  });

  it("detects known authorized paths with spaces and parentheses as whole tokens", () => {
    const known = ["/Users/me/My Dir/notes (1)"];
    expect(
      detectAbsolutePaths(
        "check /Users/me/My Dir/notes (1)/file.txt now",
        known,
      ),
    ).toEqual(["/Users/me/My Dir/notes (1)/file.txt"]);
    expect(
      detectAbsolutePaths("check /Users/me/My Dir/notes (1) now", known),
    ).toEqual(["/Users/me/My Dir/notes (1)"]);
    expect(
      detectAbsolutePaths("check ~/My Dir/notes (1)/a.md now", known),
    ).toEqual(["~/My Dir/notes (1)/a.md"]);
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/My Dir/notes (1)",
        known,
      ),
    ).toEqual([]);
    expect(
      detectAbsolutePaths("word/Users/me/My Dir/notes (1)", known),
    ).toEqual([]);
  });

  it("keeps spaced continuation segments of a known path in one token", () => {
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/sub folder/spec.md", [
        "/Users/me/My Docs (2026)",
      ]),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder/spec.md"]);
    expect(
      detectAbsolutePaths("/Users/me/My Project/src/My File.ts", [
        "/Users/me/My Project",
      ]),
    ).toEqual(["/Users/me/My Project/src/My File.ts"]);
    expect(
      detectAbsolutePaths("check /Users/me/My Dir/notes (1)/file.txt now", [
        "/Users/me/My Dir/notes (1)",
      ]),
    ).toEqual(["/Users/me/My Dir/notes (1)/file.txt"]);
  });

  it("keeps sibling and prefixed tokens after a known path whole", () => {
    const docsKnown = ["/Users/me/My Docs (2026)/notes"];
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/notes(1)", docsKnown),
    ).toEqual(["/Users/me/My Docs (2026)/notes(1)"]);
    expect(
      localPathVerdict(
        "/Users/me/My Docs (2026)/notes(1)",
        [
          {
            ...scopeFixture().grants[0],
            grant_id: "grant-notes",
            canonical_path: "/Users/me/My Docs (2026)/notes",
            is_directory: true,
          },
        ],
        null,
      ).verdict,
    ).toBe("grantable");

    const backendKnown = ["/Users/me/projects/backend"];
    expect(
      detectAbsolutePaths("/Users/me/projects/backend2", backendKnown),
    ).toEqual(["/Users/me/projects/backend2"]);
    expect(
      detectAbsolutePaths("/Users/me/projects/backend.bak", backendKnown),
    ).toEqual(["/Users/me/projects/backend.bak"]);
    expect(
      detectAbsolutePaths("/Users/me/projects/backend文档", backendKnown),
    ).toEqual(["/Users/me/projects/backend文档"]);

    expect(
      detectAbsolutePaths("open /Users/me/My Dir(1)/file", [
        "/Users/me/My Dir",
      ]),
    ).toEqual(["/Users/me/My Dir(1)/file"]);
    expect(
      detectAbsolutePaths("(see /Users/me/backend)", ["/Users/me/backend"]),
    ).toEqual(["/Users/me/backend"]);
  });

  it("preserves trailing dot segments instead of trimming them as punctuation", () => {
    const backendGrant = scopeFixture().grants[0];
    expect(
      detectAbsolutePaths("open /Users/me/projects/backend/..", [
        "/Users/me/projects/backend",
      ]),
    ).toEqual(["/Users/me/projects/backend/.."]);
    expect(
      detectAbsolutePaths("open /Users/me/projects/backend/.", [
        "/Users/me/projects/backend",
      ]),
    ).toEqual(["/Users/me/projects/backend/."]);
    expect(
      localPathVerdict("/Users/me/projects/backend/..", [backendGrant], null),
    ).toMatchObject({
      canonical: "/Users/me/projects",
      verdict: "grantable",
    });
    expect(localPathVerdict("~/worktree/..", [], null).verdict).not.toBe(
      "already",
    );
    const docsGrant = {
      ...backendGrant,
      grant_id: "grant-docs",
      canonical_path: "/Users/me/My Docs (2026)",
    };
    const parent = localPathVerdict(
      "/Users/me/My Docs (2026)/..",
      [docsGrant],
      null,
    );
    expect(parent.canonical).toBe("/Users/me");
    expect(parent.verdict).not.toBe("already");
    expect(
      localPathVerdict(
        "/Users/me/My Docs (2026)/../My Docs",
        [docsGrant],
        null,
      ),
    ).toMatchObject({
      canonical: "/Users/me/My Docs",
      verdict: "grantable",
    });
    expect(detectAbsolutePaths("read /Users/me/a.md.")).toEqual([
      "/Users/me/a.md",
    ]);
    expect(detectAbsolutePaths("read /Users/me/a.md,")).toEqual([
      "/Users/me/a.md",
    ]);
  });

  it("keeps spaced sibling segments after a known path in one token", () => {
    expect(
      detectAbsolutePaths("open /Users/me/My Docs (2026)/spec.md", [
        "/Users/me/My Docs",
      ]),
    ).toEqual(["/Users/me/My Docs (2026)/spec.md"]);
    expect(
      detectAbsolutePaths("open /Users/me/Documents/API-Specs copy/file.md", [
        "/Users/me/Documents/API-Specs",
      ]),
    ).toEqual(["/Users/me/Documents/API-Specs"]);
    const apiGrant = {
      ...scopeFixture().grants[0],
      grant_id: "grant-api",
      canonical_path: "/Users/me/Documents/API-Specs",
    };
    expect(
      localPathVerdict(
        "/Users/me/Documents/API-Specs copy/file.md",
        [apiGrant],
        null,
      ).verdict,
    ).toBe("grantable");
    expect(
      detectAbsolutePaths("open /Users/me/projects/notes (1).md", [
        "/Users/me/projects/notes",
      ]),
    ).toEqual(["/Users/me/projects/notes (1).md"]);
    expect(
      detectAbsolutePaths("check /Users/me/My Dir/notes (see note)", [
        "/Users/me/My Dir/notes",
      ]),
    ).toEqual(["/Users/me/My Dir/notes"]);
    expect(
      detectAbsolutePaths("check /Users/me/My Dir/notes (1) now", [
        "/Users/me/My Dir/notes (1)",
      ]),
    ).toEqual(["/Users/me/My Dir/notes (1)"]);
  });

  it("does not merge trailing prose, URLs or versions into a known path", () => {
    const known = ["/Users/me/proj"];
    for (const text of [
      "review /Users/me/proj README.md",
      "read /Users/me/proj https://example.com/x",
      "in /Users/me/proj e.g. src/main.ts",
      "open /Users/me/proj (v2.0)",
    ]) {
      expect(detectAbsolutePaths(text, known)).toEqual(["/Users/me/proj"]);
    }
    const projGrant = {
      ...scopeFixture().grants[0],
      grant_id: "grant-proj",
      canonical_path: "/Users/me/proj",
      is_directory: true,
    };
    const projTokens = [
      "review /Users/me/proj README.md",
      "read /Users/me/proj https://example.com/x",
      "in /Users/me/proj e.g. src/main.ts",
      "open /Users/me/proj (v2.0)",
    ].flatMap((text) => detectAbsolutePaths(text, known));
    expect(
      projTokens.map(
        (token) =>
          localPathVerdict(token, [projGrant], "/Users/me/worktree").verdict,
      ),
    ).toEqual(["already", "already", "already", "already"]);

    const workspaceTokens = detectAbsolutePaths("in /Users/me/worktree v2.0", [
      "/Users/me/worktree",
    ]);
    expect(workspaceTokens).toEqual(["/Users/me/worktree"]);
    expect(
      workspaceTokens.map(
        (token) => localPathVerdict(token, [], "/Users/me/worktree").verdict,
      ),
    ).toEqual(["already"]);
  });

  it("does not merge trailing URLs, filenames, versions or prose after continuation chunks", () => {
    const known = ["/Users/me/worktree"];
    for (const [text, expected] of [
      [
        "check /Users/me/worktree/src/App.tsx https://github.com/org/repo/pull/1",
        "/Users/me/worktree/src/App.tsx",
      ],
      [
        "check /Users/me/worktree/src/App.tsx README.md",
        "/Users/me/worktree/src/App.tsx",
      ],
      [
        "check /Users/me/worktree/src/App.tsx (v2.0)",
        "/Users/me/worktree/src/App.tsx",
      ],
      ["open /Users/me/worktree/src e.g. foo", "/Users/me/worktree/src"],
    ] as const) {
      expect(detectAbsolutePaths(text, known)).toEqual([expected]);
    }
    const detected = detectAbsolutePaths(
      "check /Users/me/projects/backend/src/App.tsx https://github.com/org/repo/pull/1",
      ["/Users/me/projects/backend"],
    );
    expect(detected).toEqual(["/Users/me/projects/backend/src/App.tsx"]);
    expect(
      localPathVerdict(detected[0] ?? "", scopeFixture().grants, null).verdict,
    ).toBe("already");
  });

  it("stops known-path continuations after ASCII sentence punctuation", () => {
    const known = ["/Users/me/proj"];
    for (const text of [
      "open /Users/me/proj/sub. Then read",
      "open /Users/me/proj/sub, then read",
      "open /Users/me/proj/sub; then read",
      "open /Users/me/proj/sub: then read",
    ]) {
      expect(detectAbsolutePaths(text, known)).toEqual(["/Users/me/proj/sub"]);
    }
    expect(
      detectAbsolutePaths("open /Users/me/worktree/src. Then read", [
        "/Users/me/worktree",
      ]),
    ).toEqual(["/Users/me/worktree/src"]);
  });

  it("does not treat non-numeric bracket annotations as known-path continuations", () => {
    const workspaceKnown = ["/Users/me/worktree"];
    expect(
      detectAbsolutePaths(
        "open /Users/me/worktree/src [read-only]",
        workspaceKnown,
      ),
    ).toEqual(["/Users/me/worktree/src"]);
    expect(
      detectAbsolutePaths("open /Users/me/worktree/src [v2.0]", workspaceKnown),
    ).toEqual(["/Users/me/worktree/src"]);
    expect(
      detectAbsolutePaths("open /Users/me/proj [tag], then /tmp/real.txt", [
        "/Users/me/proj",
      ]),
    ).toEqual(["/Users/me/proj", "/tmp/real.txt"]);
    expect(
      detectAbsolutePaths("open /Users/me/My Docs [2026]", [
        "/Users/me/My Docs",
      ]),
    ).toEqual(["/Users/me/My Docs [2026]"]);
  });

  it("keeps continuations with slash segments after bracketed or fullwidth-parenthesized names", () => {
    const workspaceKnown = ["/Users/me/worktree"];
    const texts = [
      "open /Users/me/worktree/docs (final)/src/main.ts",
      "open /Users/me/worktree/docs [draft]/src/main.ts",
      "open /Users/me/worktree/docs（终稿）/src/main.ts",
      "open /Users/me/worktree/docs （终稿）/src/main.ts",
    ];
    const expected = [
      "/Users/me/worktree/docs (final)/src/main.ts",
      "/Users/me/worktree/docs [draft]/src/main.ts",
      "/Users/me/worktree/docs（终稿）/src/main.ts",
      "/Users/me/worktree/docs （终稿）/src/main.ts",
    ];
    expect(
      texts.map((text) => detectAbsolutePaths(text, workspaceKnown)),
    ).toEqual(expected.map((token) => [token]));
    for (const token of expected) {
      expect(localPathVerdict(token, [], "/Users/me/worktree").verdict).toBe(
        "already",
      );
    }
    expect(
      detectAbsolutePaths("open /Users/me/worktree/docs（终稿）/src/main.ts", [
        "/Users/me/worktree/docs",
      ]),
    ).toEqual(["/Users/me/worktree/docs（终稿）/src/main.ts"]);
    expect(
      detectAbsolutePaths("open /Users/me/proj (v2.0)", ["/Users/me/proj"]),
    ).toEqual(["/Users/me/proj"]);
    expect(
      detectAbsolutePaths(
        "open /Users/me/worktree/src [read-only]",
        workspaceKnown,
      ),
    ).toEqual(["/Users/me/worktree/src"]);
    expect(
      detectAbsolutePaths("open /Users/me/proj [tag], then /tmp/real.txt", [
        "/Users/me/proj",
      ]),
    ).toEqual(["/Users/me/proj", "/tmp/real.txt"]);
    expect(detectAbsolutePaths("(see /Users/me/a)", ["/Users/me/a"])).toEqual([
      "/Users/me/a",
    ]);
  });

  it("does not glue separated relative tokens or bracketed annotations/URLs onto a known path", () => {
    const known = ["/Users/me/worktree", "/Users/me/proj"];
    expect(
      detectAbsolutePaths("compare /Users/me/projects/backend src/main.ts", [
        "/Users/me/projects/backend",
      ]),
    ).toEqual(["/Users/me/projects/backend"]);
    expect(
      detectAbsolutePaths("请检查 /Users/me/worktree（只读）", known),
    ).toEqual(["/Users/me/worktree"]);
    expect(
      detectAbsolutePaths(
        "check /Users/me/worktree（见 /tmp/real.txt）",
        known,
      ),
    ).toEqual(["/Users/me/worktree", "/tmp/real.txt"]);
    expect(
      detectAbsolutePaths("check /Users/me/worktree（/tmp/secret）", known),
    ).toEqual(["/Users/me/worktree", "/tmp/secret"]);
    expect(
      detectAbsolutePaths("open /Users/me/worktree[read-only]", known),
    ).toEqual(["/Users/me/worktree"]);
    expect(detectAbsolutePaths("open /Users/me/worktree(v2.0)", known)).toEqual(
      ["/Users/me/worktree"],
    );
    expect(
      detectAbsolutePaths("see /Users/me/proj (https://example.com/x)", known),
    ).toEqual(["/Users/me/proj"]);
    expect(
      detectAbsolutePaths("see /Users/me/proj（https://example.com/x）", known),
    ).toEqual(["/Users/me/proj"]);
    expect(
      detectAbsolutePaths("see /Users/me/proj [https://example.com/x]", known),
    ).toEqual(["/Users/me/proj"]);
  });

  it("keeps attached annotations, relative tokens and bracketed URLs out of known-path continuations", () => {
    const workspaceKnown = ["/Users/me/worktree"];
    expect(
      detectAbsolutePaths("请检查 /Users/me/worktree（只读）", workspaceKnown),
    ).toEqual(["/Users/me/worktree"]);
    expect(
      detectAbsolutePaths(
        "check /Users/me/worktree（见 /tmp/real.txt）",
        workspaceKnown,
      ),
    ).toEqual(["/Users/me/worktree", "/tmp/real.txt"]);
    expect(
      detectAbsolutePaths(
        "check /Users/me/worktree（/tmp/secret）",
        workspaceKnown,
      ),
    ).toEqual(["/Users/me/worktree", "/tmp/secret"]);
    expect(
      detectAbsolutePaths("open /Users/me/worktree[read-only]", workspaceKnown),
    ).toEqual(["/Users/me/worktree"]);
    expect(
      detectAbsolutePaths("open /Users/me/worktree(v2.0)", workspaceKnown),
    ).toEqual(["/Users/me/worktree"]);
    expect(
      detectAbsolutePaths("compare /Users/me/projects/backend src/main.ts", [
        "/Users/me/projects/backend",
      ]),
    ).toEqual(["/Users/me/projects/backend"]);
    const projKnown = ["/Users/me/proj"];
    for (const text of [
      "see /Users/me/proj (https://example.com/x)",
      "see /Users/me/proj（https://example.com/x）",
      "see /Users/me/proj [https://example.com/x]",
    ]) {
      expect(detectAbsolutePaths(text, projKnown)).toEqual(["/Users/me/proj"]);
    }
    expect(isTranslatablePathReason("path does not exist")).toBe(true);
    expect(isTranslatablePathReason("path cannot be resolved")).toBe(true);
    expect(isTranslatablePathReason("Blocked by host policy")).toBe(false);
    expect(
      isTranslatablePathReason(
        "Credential stores and private keys are permanently blocked.",
      ),
    ).toBe(true);
  });

  it("keeps both quote characters inside a quoted or backticked path", () => {
    expect(
      detectAbsolutePaths(`open "/Users/me/John's Project/file.txt" now`),
    ).toEqual(["/Users/me/John's Project/file.txt"]);
    expect(
      detectAbsolutePaths(`open '/Users/me/John"s Project/file.txt' now`),
    ).toEqual(['/Users/me/John"s Project/file.txt']);
    expect(
      detectAbsolutePaths("open `/Users/me/John's Project/file.txt` now"),
    ).toEqual(["/Users/me/John's Project/file.txt"]);
    expect(
      detectAbsolutePaths('open `/Users/me/John"s Project/file.txt` now'),
    ).toEqual(['/Users/me/John"s Project/file.txt']);
    expect(
      detectAbsolutePaths(`open "~/My 'quoted' Dir/file.txt" now`),
    ).toEqual(["~/My 'quoted' Dir/file.txt"]);
    expect(
      detectAbsolutePaths("open '/Users/me/Jane`s Project/file.txt' now"),
    ).toEqual(["/Users/me/Jane`s Project/file.txt"]);
  });

  it("keeps whitespace-separated sibling absolute paths as separate tokens", () => {
    const backendKnown = ["/Users/me/projects/backend"];
    const backendGrant = scopeFixture().grants[0];
    expect(
      detectAbsolutePaths(
        "compare /Users/me/projects/backend /etc/passwd",
        backendKnown,
      ),
    ).toEqual(["/Users/me/projects/backend", "/etc/passwd"]);
    const siblingTokens = detectAbsolutePaths(
      "compare /Users/me/projects/backend /tmp/other.txt",
      backendKnown,
    );
    expect(siblingTokens).toEqual([
      "/Users/me/projects/backend",
      "/tmp/other.txt",
    ]);
    expect(
      siblingTokens.map(
        (token) => localPathVerdict(token, [backendGrant], null).verdict,
      ),
    ).toEqual(["already", "grantable"]);
    const spacedKnown = ["/Users/me/My Docs (2026)"];
    expect(
      detectAbsolutePaths(
        "open /Users/me/My Docs (2026) /etc/passwd",
        spacedKnown,
      ),
    ).toEqual(["/Users/me/My Docs (2026)", "/etc/passwd"]);
    expect(
      detectAbsolutePaths(
        "/Users/me/My Docs (2026)/sub folder /etc/passwd",
        spacedKnown,
      ),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder", "/etc/passwd"]);
  });

  it("does not let URL- or word-suppressed known paths swallow following real paths", () => {
    const singleKnown = ["/Users/me/a"];
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/a /tmp/real.txt",
        singleKnown,
      ),
    ).toEqual(["/tmp/real.txt"]);
    expect(
      detectAbsolutePaths("word/Users/me/a /tmp/real.txt", singleKnown),
    ).toEqual(["/tmp/real.txt"]);
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/a/file.txt",
        singleKnown,
      ),
    ).toEqual([]);
    const spacedKnown = ["/Users/me/My Dir/notes (1)"];
    expect(
      detectAbsolutePaths(
        "word/Users/me/My Dir/notes (1)/file.txt",
        spacedKnown,
      ),
    ).toEqual([]);
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/My Dir/notes (1) /tmp/real.txt",
        spacedKnown,
      ),
    ).toEqual(["/tmp/real.txt"]);
  });

  it("does not absorb prose after a trailing dot segment on a known path", () => {
    const known = ["/Users/me/a"];
    expect(detectAbsolutePaths("open /Users/me/a/.. please", known)).toEqual([
      "/Users/me/a/..",
    ]);
    expect(detectAbsolutePaths("open /Users/me/a/.., please", known)).toEqual([
      "/Users/me/a/..",
    ]);
    expect(detectAbsolutePaths("open /Users/me/a/. please", known)).toEqual([
      "/Users/me/a/.",
    ]);
    expect(detectAbsolutePaths("/Users/me/a/../My File.ts", known)).toEqual([
      "/Users/me/a/../My File.ts",
    ]);
  });

  it("keeps spaced continuation words but drops trailing prose", () => {
    const known = ["/Users/me/My Docs (2026)"];
    expect(
      detectAbsolutePaths(
        "summarize /Users/me/My Docs (2026)/sub folder",
        known,
      ),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder"]);
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/notes (1)", known),
    ).toEqual(["/Users/me/My Docs (2026)/notes (1)"]);
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/sub folder now", known),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder"]);
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/sub folder/", known),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder/"]);
    expect(
      detectAbsolutePaths("/Users/me/My Docs (2026)/sub folder/spec.md", known),
    ).toEqual(["/Users/me/My Docs (2026)/sub folder/spec.md"]);
    expect(
      detectAbsolutePaths("check /Users/me/My Dir/notes (1)/file.txt now", [
        "/Users/me/My Dir/notes (1)",
      ]),
    ).toEqual(["/Users/me/My Dir/notes (1)/file.txt"]);
  });

  it("suppresses continuation fragments inside URL- or word-adjacent known paths", () => {
    const known = ["/Users/me/My Dir/notes (1)"];
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/My Dir/notes (1)/file.txt now",
        known,
      ),
    ).toEqual([]);
    expect(
      detectAbsolutePaths("word/Users/me/My Dir/notes (1)/file.txt", known),
    ).toEqual([]);
    expect(
      detectAbsolutePaths("x/Users/me/My Dir/notes (1)/sub dir/a b.txt", known),
    ).toEqual([]);
    expect(
      detectAbsolutePaths(
        "see https://host.example/Users/me/My Dir/notes (1)/file.txt then /Users/me/real.md",
        known,
      ),
    ).toEqual(["/Users/me/real.md"]);
  });

  it("detects quoted and backticked paths with spaces without known paths", () => {
    expect(detectAbsolutePaths('open "/Users/me/My Dir/file.txt" now')).toEqual(
      ["/Users/me/My Dir/file.txt"],
    );
    expect(detectAbsolutePaths("open `/Users/me/My Dir/file.txt` now")).toEqual(
      ["/Users/me/My Dir/file.txt"],
    );
    expect(detectAbsolutePaths("open '~/My Dir/file.txt' now")).toEqual([
      "~/My Dir/file.txt",
    ]);
    expect(
      detectAbsolutePaths('"/Users/me/My Dir/file.txt" and /opt/a/b'),
    ).toEqual(["/Users/me/My Dir/file.txt", "/opt/a/b"]);
  });

  it("does not treat relative ./ and ../ paths as absolute root paths", () => {
    expect(detectAbsolutePaths("edit ./src/main.ts")).toEqual([]);
    expect(detectAbsolutePaths("cat ../secrets.txt")).toEqual([]);
    expect(
      detectAbsolutePaths("run ./scripts/check-test-inventory.js"),
    ).toEqual([]);
    expect(
      detectAbsolutePaths("read /Users/me/a.md and ~/notes/spec.md and /tmp/x"),
    ).toEqual(["/Users/me/a.md", "~/notes/spec.md", "/tmp/x"]);
    expect(
      detectAbsolutePaths('open "/Users/me/a.md" and (see /opt/b/c) now'),
    ).toEqual(["/Users/me/a.md", "/opt/b/c"]);
  });

  it("skips complete and incomplete extension tokens", () => {
    expect(
      detectAbsolutePaths(
        "@skill @skill: @command @command: @skill:worker @command:review @command:prompts/review",
      ),
    ).toEqual([]);
    expect(
      detectAbsolutePaths("@skill @skill: then /Users/me/a.md and @command:"),
    ).toEqual(["/Users/me/a.md"]);
  });

  it("ends path tokens before CJK enumeration and colon punctuation", () => {
    expect(detectAbsolutePaths("可用 @command、@skill 查看")).toEqual([]);
    expect(detectAbsolutePaths("输入 @command：说明 然后继续")).toEqual([]);
    expect(detectAbsolutePaths("用 @skill、 调用")).toEqual([]);
    expect(detectAbsolutePaths("查看 /Users/me/a.md、/Users/me/b.md")).toEqual([
      "/Users/me/a.md",
      "/Users/me/b.md",
    ]);
  });

  it("stops path tokens and known continuations at Chinese quotation and bracket marks", () => {
    const known = ["/Users/me/projects/backend"];
    expect(
      detectAbsolutePaths(
        "请检查「/Users/me/projects/backend/src/main.rs」的改动",
        known,
      ),
    ).toEqual(["/Users/me/projects/backend/src/main.rs"]);
    expect(
      localPathVerdict(
        "/Users/me/projects/backend/src/main.rs",
        scopeFixture().grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(
      detectAbsolutePaths("请检查“/Users/me/notes/spec.md”的改动"),
    ).toEqual(["/Users/me/notes/spec.md"]);
    expect(detectAbsolutePaths("请检查“/Users/me/notes/spec.md”")).toEqual([
      "/Users/me/notes/spec.md",
    ]);
    expect(detectAbsolutePaths("请检查「/Users/me/My Dir/file.md」")).toEqual([
      "/Users/me/My Dir/file.md",
    ]);
    expect(detectAbsolutePaths("请检查“/Users/me/My Dir/file.md”")).toEqual([
      "/Users/me/My Dir/file.md",
    ]);
    expect(detectAbsolutePaths("请检查『/Users/me/My Dir/file.md』")).toEqual([
      "/Users/me/My Dir/file.md",
    ]);
    expect(detectAbsolutePaths("请检查《/Users/me/My Dir/file.md》")).toEqual([
      "/Users/me/My Dir/file.md",
    ]);
  });

  it("handles fullwidth parentheses and quotes without fabricating suffix fragments", () => {
    expect(detectAbsolutePaths("请检查（/Users/me/a）")).toEqual([
      "/Users/me/a",
    ]);
    expect(
      detectAbsolutePaths("请检查（/Users/me/a）", ["/Users/me/a"]),
    ).toEqual(["/Users/me/a"]);
    expect(detectAbsolutePaths("请检查（见 /Users/me/a）")).toEqual([
      "/Users/me/a",
    ]);
    expect(detectAbsolutePaths("请检查“/Users/me/a”和（/Users/me/b）")).toEqual(
      ["/Users/me/a", "/Users/me/b"],
    );
    expect(
      detectAbsolutePaths("open /Users/me/notes (final)/src/main.ts"),
    ).toEqual(["/Users/me/notes"]);
    expect(
      detectAbsolutePaths("open /Users/me/notes [draft]/src/main.ts"),
    ).toEqual(["/Users/me/notes"]);
    expect(
      detectAbsolutePaths("open /Users/me/notes（终稿）/src/main.ts"),
    ).toEqual(["/Users/me/notes"]);
  });

  it("keeps balanced parentheses inside generic paths and trims unmatched trailing brackets", () => {
    expect(
      detectAbsolutePaths("look at /Users/me/notes(1)/a.md please"),
    ).toEqual(["/Users/me/notes(1)/a.md"]);
    expect(detectAbsolutePaths("(see /Users/me/a)")).toEqual(["/Users/me/a"]);
    expect(detectAbsolutePaths("[see /Users/me/a]")).toEqual(["/Users/me/a"]);
    expect(detectAbsolutePaths("(/Users/me/notes(1)/a.md)")).toEqual([
      "/Users/me/notes(1)/a.md",
    ]);
  });

  it("trims unmatched opening and embedded closing brackets from generic paths", () => {
    expect(detectAbsolutePaths("open /tmp/foo(see note)")).toEqual([
      "/tmp/foo",
    ]);
    expect(detectAbsolutePaths("open /Users/me/proj(见 /tmp/x)")).toEqual([
      "/Users/me/proj",
      "/tmp/x",
    ]);
    expect(detectAbsolutePaths("请检查(/tmp/foo)的改动")).toEqual(["/tmp/foo"]);
    expect(
      detectAbsolutePaths("look at /Users/me/notes(1)/a.md please"),
    ).toEqual(["/Users/me/notes(1)/a.md"]);
  });

  it("normalizes dot segments and does not treat traversals as covered by directory grants", () => {
    const grants = scopeFixture().grants;
    const escaped = localPathVerdict(
      "/Users/me/projects/backend/../secret",
      grants,
      "/Users/me/worktree",
    );
    expect(escaped.canonical).toBe("/Users/me/projects/secret");
    expect(escaped.verdict).toBe("grantable");
    expect(
      localPathVerdict(
        "/Users/me/projects/backend/./src/main.rs",
        grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(
      localPathVerdict(
        "~/foo/../.ssh/id_ed25519",
        grants,
        "/Users/me/worktree",
      ),
    ).toMatchObject({
      canonical: "~/.ssh/id_ed25519",
      verdict: "blocked",
    });
    expect(
      localPathVerdict("~/../.ssh/id_ed25519", grants, "/Users/me/worktree"),
    ).toMatchObject({
      canonical: "~/.ssh/id_ed25519",
      verdict: "blocked",
    });
  });

  it("treats the session workspace subtree as already in scope", () => {
    const grants = scopeFixture().grants;
    expect(
      localPathVerdict("/Users/me/worktree", grants, "/Users/me/worktree"),
    ).toEqual({
      canonical: "/Users/me/worktree",
      verdict: "already",
      reason: "Already in the current session scope.",
    });
    expect(
      localPathVerdict(
        "/Users/me/worktree/src/main.ts",
        grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(
      localPathVerdict("~/worktree/src/main.ts", grants, "/Users/me/worktree")
        .verdict,
    ).toBe("already");
    expect(
      localPathVerdict(
        "/Users/me/worktree-other/file",
        grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("grantable");
  });

  it("does not conflate different users' home prefixes in coverage comparisons", () => {
    const grants = scopeFixture().grants;
    expect(
      localPathVerdict(
        "/Users/alice/worktree/file.txt",
        [],
        "/Users/me/worktree",
      ).verdict,
    ).toBe("grantable");
    expect(
      localPathVerdict("/Users/alice/projects/backend/file.txt", grants, null)
        .verdict,
    ).toBe("grantable");
    const reconciled = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/data/link",
        canonical_path: "/Users/alice/data/file.txt",
        allowed: true,
        is_directory: false,
        rule: "grantable",
        reason: null,
      },
      "/Users/me/data/link",
      [
        {
          ...grants[0],
          grant_id: "grant-data",
          canonical_path: "/Users/me/data",
        },
      ],
      "/Users/me/demo",
    );
    expect(reconciled.rule).toBe("grantable");
    expect(reconciled.canonical_path).toBe("/Users/alice/data/file.txt");
    expect(
      localPathVerdict(
        "~/projects/backend/src/main.rs",
        grants,
        "/Users/me/worktree",
      ).verdict,
    ).toBe("already");
    expect(
      localPathVerdict("~/worktree/src/main.ts", [], "/Users/me/worktree")
        .verdict,
    ).toBe("already");
    expect(
      localPathVerdict(
        "/Users/alice/worktree/file.txt",
        [],
        "/home/me/worktree",
      ).verdict,
    ).toBe("grantable");
  });

  it("reconciles host preflight with draft scope", () => {
    const grants = scopeFixture().grants;
    const hostResult = (
      overrides: Partial<PathPreflightResult> = {},
    ): PathPreflightResult => ({
      requested_path: "/Users/me/projects/backend/src/main.rs",
      canonical_path: "/Users/me/projects/backend/src/main.rs",
      allowed: true,
      is_directory: false,
      rule: "grantable",
      reason: null,
      ...overrides,
    });

    const covered = reconcilePreflightWithScope(
      hostResult(),
      "/Users/me/projects/backend/src/main.rs",
      grants,
      "/Users/me/worktree",
    );
    expect(covered.rule).toBe("already_covered");
    expect(covered.canonical_path).toBe(
      "/Users/me/projects/backend/src/main.rs",
    );

    const outside = reconcilePreflightWithScope(
      hostResult({
        requested_path: "/Users/me/notes/spec.md",
        canonical_path: "/Users/me/notes/spec.md",
      }),
      "/Users/me/notes/spec.md",
      grants,
      "/Users/me/worktree",
    );
    expect(outside.rule).toBe("grantable");
    expect(outside.allowed).toBe(true);

    const blockedResult = hostResult({
      requested_path: "/opt/secret/file",
      canonical_path: "/opt/secret/file",
      allowed: false,
      rule: "blocked",
      reason: "blocked by host",
    });
    expect(
      reconcilePreflightWithScope(
        blockedResult,
        "/opt/secret/file",
        grants,
        "/Users/me/worktree",
      ),
    ).toBe(blockedResult);

    const hardDenied = reconcilePreflightWithScope(
      hostResult({
        requested_path: "~/.ssh/id_ed25519",
        canonical_path: "/Users/me/.ssh/id_ed25519",
      }),
      "~/.ssh/id_ed25519",
      grants,
      "/Users/me/worktree",
    );
    expect(hardDenied).toMatchObject({
      allowed: false,
      rule: "blocked",
      canonical_path: "/Users/me/.ssh/id_ed25519",
    });
    expect(hardDenied.reason).toContain("Credential stores");

    const workspace = reconcilePreflightWithScope(
      hostResult({
        requested_path: "/Users/me/worktree/src/main.ts",
        canonical_path: "/Users/me/worktree/src/main.ts",
      }),
      "/Users/me/worktree/src/main.ts",
      grants,
      "/Users/me/worktree",
    );
    expect(workspace.rule).toBe("already_covered");
  });

  it("reconciles a path-does-not-exist block by the host canonical path, not the raw grant path", () => {
    const draftGrant = {
      ...scopeFixture().grants[0],
      grant_id: "grant-data",
      canonical_path: "/Users/me/data",
    };
    const escapedBlocked: PathPreflightResult = {
      requested_path: "/Users/me/data/link/new.txt",
      canonical_path: "/Users/me/secrets/new.txt",
      allowed: false,
      is_directory: false,
      rule: "blocked",
      reason: "path does not exist",
    };
    const escaped = reconcilePreflightWithScope(
      escapedBlocked,
      "/Users/me/data/link/new.txt",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(escaped).toBe(escapedBlocked);
    expect(escaped).toMatchObject({
      allowed: false,
      rule: "blocked",
      canonical_path: "/Users/me/secrets/new.txt",
      reason: "path does not exist",
    });

    const covered = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/data/link/new.txt",
        canonical_path: "/Users/me/data/src/new.ts",
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
      },
      "/Users/me/data/link/new.txt",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(covered).toMatchObject({
      allowed: true,
      rule: "already_covered",
      canonical_path: "/Users/me/data/src/new.ts",
      reason: null,
    });
  });

  it("keeps a locally authorized draft path allowed when the host reports path does not exist", () => {
    const draftGrant = {
      ...scopeFixture().grants[0],
      grant_id: "grant-demo",
      canonical_path: "/Users/me/demo",
    };
    const reconciled = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/demo/src/new.ts",
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
      },
      "/Users/me/demo/src/new.ts",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(reconciled).toMatchObject({
      allowed: true,
      rule: "already_covered",
      canonical_path: "/Users/me/demo/src/new.ts",
      reason: null,
    });

    const workspaceReconciled = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/demo/src/new.ts",
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
      },
      "/Users/me/demo/src/new.ts",
      [],
      "/Users/me/demo",
    );
    expect(workspaceReconciled).toMatchObject({
      allowed: true,
      rule: "already_covered",
      canonical_path: "/Users/me/demo/src/new.ts",
      reason: null,
    });

    const credentialBlocked = reconcilePreflightWithScope(
      {
        requested_path: "~/.ssh/id_ed25519",
        canonical_path: "/Users/me/.ssh/id_ed25519",
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "Credential stores and private keys are permanently blocked.",
      },
      "~/.ssh/id_ed25519",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(credentialBlocked).toMatchObject({
      allowed: false,
      rule: "blocked",
      reason: "Credential stores and private keys are permanently blocked.",
    });

    const hardDenyBlocked = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/demo/src/new.ts",
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "hard_deny",
        reason: "blocked by host",
      },
      "/Users/me/demo/src/new.ts",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(hardDenyBlocked).toMatchObject({
      allowed: false,
      rule: "hard_deny",
      reason: "blocked by host",
    });

    const localBlocked = reconcilePreflightWithScope(
      {
        requested_path: "/Users/me/.ssh/new_key",
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
      },
      "/Users/me/.ssh/new_key",
      [draftGrant],
      "/Users/me/demo",
    );
    expect(localBlocked).toMatchObject({
      allowed: false,
      rule: "blocked",
      reason: "path does not exist",
    });
  });

  it("keeps host grantable when the canonical path escapes the draft grant or workspace", () => {
    const grants = scopeFixture().grants;
    const hostResult = (
      requestedPath: string,
      canonicalPath: string,
    ): PathPreflightResult => ({
      requested_path: requestedPath,
      canonical_path: canonicalPath,
      allowed: true,
      is_directory: false,
      rule: "grantable",
      reason: null,
    });

    const escapedGrant = reconcilePreflightWithScope(
      hostResult(
        "/Users/me/projects/backend/link",
        "/Users/me/secrets/escaped",
      ),
      "/Users/me/projects/backend/link",
      grants,
      "/Users/me/worktree",
    );
    expect(escapedGrant).toMatchObject({
      rule: "grantable",
      allowed: true,
      canonical_path: "/Users/me/secrets/escaped",
    });

    const escapedWorkspace = reconcilePreflightWithScope(
      hostResult("/Users/me/worktree/link", "/Users/me/secrets/escaped"),
      "/Users/me/worktree/link",
      grants,
      "/Users/me/worktree",
    );
    expect(escapedWorkspace).toMatchObject({
      rule: "grantable",
      allowed: true,
      canonical_path: "/Users/me/secrets/escaped",
    });

    const coveredCanonical = reconcilePreflightWithScope(
      hostResult(
        "/Users/me/projects/backend/link",
        "/Users/me/projects/backend/src/main.rs",
      ),
      "/Users/me/projects/backend/link",
      grants,
      "/Users/me/worktree",
    );
    expect(coveredCanonical).toMatchObject({
      rule: "already_covered",
      canonical_path: "/Users/me/projects/backend/src/main.rs",
    });
  });

  it("maps new and legacy preflight rules onto the three verdicts", () => {
    const base = {
      requested_path: "/Users/me/notes/spec.md",
      canonical_path: "/Users/me/notes/spec.md",
      is_directory: false,
      reason: null,
    };
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "grantable" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("grantable");
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "already_covered" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("already");
    expect(
      verdictFromPreflight(
        { ...base, allowed: false, rule: "blocked", reason: "no" },
        "/Users/me/notes/spec.md",
      ),
    ).toEqual({
      canonical: "/Users/me/notes/spec.md",
      verdict: "blocked",
      reason: "no",
    });
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "outside_scope" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("grantable");
    expect(
      verdictFromPreflight(
        { ...base, allowed: true, rule: "granted" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("already");
    expect(
      verdictFromPreflight(
        { ...base, allowed: false, rule: "hard_deny", reason: "blocked" },
        "/Users/me/notes/spec.md",
      ).verdict,
    ).toBe("blocked");
  });

  it("renders the compact access scope tabs, path rows, capability rows and escape hatch menu", async () => {
    const user = userEvent.setup();
    const onOpenAuthorizedPaths = vi.fn();
    const onUpdatePathGrantMode = vi.fn();
    const onRevokePathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const onSetCapability = vi.fn();
    const onSetIsolationMode = vi.fn();
    const { rerender } = render(
      <AccessScopeSection
        scope={scopeFixture()}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetCapability={onSetCapability}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Access Scope")).toBeInTheDocument();
    expect(screen.getByTestId("access-scope-source-status")).toHaveTextContent(
      "This session only",
    );
    expect(screen.getByText("Current session workspace")).toBeInTheDocument();
    expect(screen.getByText("RW · inherent")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Other sessions, $HOME and ~/.braid core state are blocked.",
      ),
    ).toBeInTheDocument();
    expect(screen.getByText("Authorized Paths (2)")).toBeInTheDocument();
    expect(screen.getByText("Session Capabilities (0/10)")).toBeInTheDocument();
    expect(
      screen.getByRole("tab", { name: "Authorized Paths (2)" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      screen.getByRole("tab", { name: "Session Capabilities (0/10)" }),
    ).toHaveAttribute("aria-selected", "false");
    expect(screen.getByTestId("access-scope-tab-body").className).toContain(
      "h-40",
    );
    expect(screen.getByTestId("access-scope-tab-body").className).toContain(
      "overflow-y-auto",
    );
    expect(screen.queryByText("Signing & Keys")).not.toBeInTheDocument();

    const rows = screen.getAllByTestId("access-scope-path-row");
    expect(rows).toHaveLength(2);
    const pathText = within(rows[0]).getByTitle("/Users/me/projects/backend");
    expect(pathText).toHaveAttribute("dir", "rtl");
    expect(pathText.style.direction).toBe("rtl");
    expect(pathText.style.textAlign).toBe("left");
    expect(pathText).toHaveTextContent("~/projects/backend");
    expect(
      within(rows[0]).getByText("Directory · pre grant panel"),
    ).toBeInTheDocument();
    expect(
      within(rows[1]).getByText("Directory · user template"),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/backend",
      }),
    );
    expect(onUpdatePathGrantMode).toHaveBeenCalledWith("grant-1", "read_write");

    await user.click(
      screen.getByRole("button", {
        name: "Revoke /Users/me/Documents/API-Specs",
      }),
    );
    expect(onRevokePathGrant).toHaveBeenCalledWith("grant-2");

    await user.click(screen.getByRole("button", { name: "Manage" }));
    expect(onOpenAuthorizedPaths).toHaveBeenCalled();

    await user.click(
      screen.getByRole("tab", { name: "Session Capabilities (0/10)" }),
    );
    expect(screen.getByText("Signing & Keys")).toBeInTheDocument();
    expect(
      screen.getByText("Off: SSH and GPG agent signing are unavailable."),
    ).toBeInTheDocument();
    for (const label of [
      "Terminal Access",
      "Containers & Docker",
      "Browser Access",
      "Git & GitHub CLI",
      "Development Tools",
      "Desktop Interaction",
      "App Automation",
      "Cloud CLI Credentials",
      "Global Installs",
    ]) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }
    expect(screen.getAllByText("High risk")).toHaveLength(3);
    expect(screen.getAllByTestId(/^access-scope-capability-/)).toHaveLength(10);
    const sshDescription = within(
      screen.getByTestId("access-scope-capability-signing"),
    ).getByTitle("Off: SSH and GPG agent signing are unavailable.");
    expect(sshDescription).toBeInTheDocument();
    for (const id of [
      "signing",
      "terminal",
      "docker",
      "browser",
      "git",
      "dev_tools",
      "desktop",
      "automation",
      "cloud",
      "global_install",
    ]) {
      expect(
        within(screen.getByTestId(`access-scope-capability-${id}`)).getByRole(
          "switch",
        ),
      ).toBeInTheDocument();
    }
    for (const id of ["automation", "cloud", "global_install"]) {
      expect(screen.getByTestId(`access-scope-risk-${id}`)).toHaveTextContent(
        "High risk",
      );
    }

    await user.click(screen.getByRole("switch", { name: "Signing & Keys" }));
    expect(onSetSshAgentAccess).toHaveBeenCalledWith(true);

    await user.click(
      screen.getByRole("switch", { name: "Containers & Docker" }),
    );
    expect(onSetCapability).toHaveBeenCalledWith("docker", true);

    expect(
      screen.queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "More actions" }));
    const escapeButton = screen.getByRole("button", {
      name: /Disable isolation/i,
    });
    await user.click(escapeButton);
    expect(onSetIsolationMode).not.toHaveBeenCalled();
    expect(
      screen.getByRole("button", { name: /Confirm disable isolation/i }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(
      screen.queryByRole("button", { name: /Confirm disable isolation/i }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /Disable isolation/i }),
    ).toBeInTheDocument();
    expect(onSetIsolationMode).not.toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: /Disable isolation/i }),
    );
    await user.click(
      screen.getByRole("button", { name: /Confirm disable isolation/i }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("unrestricted_override");

    rerender(
      <AccessScopeSection
        scope={scopeFixture({ isolation_mode: "unrestricted_override" })}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Unrestricted")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Full host filesystem access, including $HOME and other sessions.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "More actions" }));
    await user.click(
      screen.getByRole("button", { name: /Restore workspace isolation/i }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("strict");
  });

  it("renders the empty authorized paths state and hides the escape hatch menu without a handler", async () => {
    const user = userEvent.setup();
    const onOpenAuthorizedPaths = vi.fn();
    render(
      <AccessScopeSection
        scope={scopeFixture({ grants: [], ssh_agent_access: false })}
        onOpenAuthorizedPaths={onOpenAuthorizedPaths}
      />,
    );
    expect(screen.getByText("Authorized Paths (0)")).toBeInTheDocument();
    expect(
      screen.getByText("Restricted to this session workspace only."),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "+ Add paths" }));
    expect(onOpenAuthorizedPaths).toHaveBeenCalled();
    expect(
      screen.queryByRole("button", { name: "More actions" }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
  });

  it("renders graded path and SSH approval cards", async () => {
    const user = userEvent.setup();
    const onRespond = vi.fn();
    const baseApproval = {
      approval_id: "a1",
      thread_id: "thread-1",
      turn_id: "turn-1",
      subagent_id: null,
      status: "pending" as const,
      decision: null,
      resolved_by_client: null,
      created_at: 1,
      resolved_at: null,
    };
    const { rerender } = render(
      <ApprovalCard
        approval={{
          ...baseApproval,
          kind: "path_access",
          request: {
            tool_name: "sandbox",
            command: null,
            payload: {
              path: "/Users/me/Downloads/shared-schemas/order.proto",
              operation: "read",
              reason: "permission denied",
            },
          },
        }}
        onRespond={onRespond}
      />,
    );
    expect(
      screen.getByText("Outside workspace path access"),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Allow directory (read-only)" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas",
      is_directory: true,
      access_mode: "read_only",
      scope: "session",
    });
    onRespond.mockClear();
    await user.click(
      screen.getByRole("button", { name: "Allow this file (read-only)" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas/order.proto",
      is_directory: false,
      access_mode: "read_only",
      scope: "session",
    });
    onRespond.mockClear();
    await user.click(screen.getByRole("button", { name: "Allow read/write" }));
    expect(onRespond).not.toHaveBeenCalled();
    await user.click(
      screen.getByRole("button", { name: "Confirm read/write" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved", {
      canonical_path: "/Users/me/Downloads/shared-schemas",
      is_directory: true,
      access_mode: "read_write",
      scope: "session",
    });

    onRespond.mockClear();
    rerender(
      <ApprovalCard
        approval={{
          ...baseApproval,
          approval_id: "a2",
          kind: "ssh_access",
          request: {
            tool_name: null,
            command: 'ssh node4 "tail -n 50 /var/log/error.log"',
            payload: {},
          },
        }}
        onRespond={onRespond}
      />,
    );
    expect(screen.getByText("SSH agent access")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Allow SSH agent for this session" }),
    );
    expect(onRespond).toHaveBeenCalledWith("approved");
  });

  it("composer opens the click-toggled popover, switches tabs and sends only confirmed grants", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const onAddPathGrant = vi.fn();
    const onUpdatePathGrantMode = vi.fn();
    const onRevokePathGrant = vi.fn();
    const onSetSshAgentAccess = vi.fn();
    const onSetIsolationMode = vi.fn();
    const presets: QuickPresetDir[] = [
      {
        preset_id: "documents",
        label: "Documents",
        path: "/Users/me/Documents",
        exists: true,
      },
      {
        preset_id: "desktop",
        label: "Desktop",
        path: "/Users/me/Desktop",
        exists: false,
      },
    ];
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: true,
        is_directory: false,
        rule: "grantable",
        reason: null,
      }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={onSubmit}
        accessScope={scopeFixture()}
        quickPresets={presets}
        onAddPathGrant={onAddPathGrant}
        onUpdatePathGrantMode={onUpdatePathGrantMode}
        onRevokePathGrant={onRevokePathGrant}
        onSetSshAgentAccess={onSetSshAgentAccess}
        onSetIsolationMode={onSetIsolationMode}
        onPreflightPath={preflight}
      />,
    );
    const grantButton = screen.getByRole("button", { name: "Access Scope" });
    expect(grantButton).toHaveTextContent("2");
    expect(grantButton).toHaveAttribute("aria-haspopup", "dialog");
    expect(grantButton).toHaveAttribute("aria-expanded", "false");
    expect(grantButton.querySelector('[data-icon="shield"]')).not.toBeNull();
    expect(
      screen.queryByTestId("composer-access-scope-popover"),
    ).not.toBeInTheDocument();

    await user.click(grantButton);
    expect(grantButton).toHaveAttribute("aria-expanded", "true");
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(popover).toHaveAttribute("role", "dialog");
    expect(popover.className).toContain("w-[360px]");
    expect(popover.className).not.toContain("max-h-[70vh]");
    expect(within(popover).getByText("Access Scope")).toBeInTheDocument();
    expect(
      within(popover).getByText("Current session workspace"),
    ).toBeInTheDocument();
    expect(within(popover).getByText("RW · inherent")).toBeInTheDocument();
    expect(
      within(popover).getByText("Authorized Paths (2)"),
    ).toBeInTheDocument();
    expect(
      within(popover).getByText("Session Capabilities (0/10)"),
    ).toBeInTheDocument();
    expect(
      within(popover).queryByText("Signing & Keys"),
    ).not.toBeInTheDocument();

    await user.click(
      within(popover).getByRole("button", {
        name: "Toggle access mode for /Users/me/projects/backend",
      }),
    );
    expect(onUpdatePathGrantMode).toHaveBeenCalledWith("grant-1", "read_write");

    await user.click(
      within(popover).getByRole("button", {
        name: "Revoke /Users/me/Documents/API-Specs",
      }),
    );
    expect(onRevokePathGrant).toHaveBeenCalledWith("grant-2");

    await user.click(
      within(popover).getByRole("tab", { name: "Session Capabilities (0/10)" }),
    );
    expect(within(popover).getByText("Signing & Keys")).toBeInTheDocument();
    expect(
      within(popover).getByText(
        "Off: SSH and GPG agent signing are unavailable.",
      ),
    ).toBeInTheDocument();
    await user.click(
      within(popover).getByRole("switch", { name: "Signing & Keys" }),
    );
    expect(onSetSshAgentAccess).toHaveBeenCalledWith(true);

    expect(
      within(popover).queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
    await user.click(
      within(popover).getByRole("button", { name: "More actions" }),
    );
    expect(
      within(popover).getByRole("button", { name: /Disable isolation/i }),
    ).toBeInTheDocument();

    await user.click(within(popover).getByRole("button", { name: "Manage" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Authorized Paths & Capabilities",
    });
    expect(dialog).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: /^DesktopUnavailable/ }),
    );
    expect(onAddPathGrant).not.toHaveBeenCalled();
    await user.click(screen.getByRole("button", { name: /^Documents/ }));
    expect(onAddPathGrant).toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Done" }));

    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "check /Users/me/notes/spec.md please",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalled());
    const allowButton = await screen.findByRole("button", { name: "Allow RO" });
    expect(
      screen.queryByText("Read-only access for this session"),
    ).not.toBeInTheDocument();
    await user.click(allowButton);
    expect(
      screen.getByText("Read-only access for this session"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        confirmedPathGrants: [
          {
            path: "/Users/me/notes/spec.md",
            access_mode: "read_only",
            scope: "session",
          },
        ],
      }),
    );
  });

  it("composer shows the unrestricted access scope state and restores isolation from the menu", async () => {
    const user = userEvent.setup();
    const onSetIsolationMode = vi.fn();
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture({
          isolation_mode: "unrestricted_override",
          grants: [],
        })}
        onSetIsolationMode={onSetIsolationMode}
      />,
    );
    const trigger = screen.getByRole("button", { name: "Access Scope" });
    expect(trigger.querySelector('[data-icon="shield-alert"]')).not.toBeNull();
    expect(trigger.querySelector('[data-icon="shield"]')).toBeNull();
    expect(trigger.textContent?.trim()).toBe("");

    await user.click(trigger);
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(within(popover).getByText("Unrestricted")).toBeInTheDocument();
    await user.click(
      within(popover).getByRole("button", { name: "More actions" }),
    );
    await user.click(
      within(popover).getByRole("button", {
        name: /Restore workspace isolation/i,
      }),
    );
    expect(onSetIsolationMode).toHaveBeenCalledWith("strict");
  });

  it("composer hides the escape hatch menu when no isolation handler is supplied", async () => {
    const user = userEvent.setup();
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Access Scope" }));
    const popover = screen.getByTestId("composer-access-scope-popover");
    expect(
      within(popover).queryByRole("button", { name: "More actions" }),
    ).not.toBeInTheDocument();
    expect(
      within(popover).queryByRole("button", { name: /Disable isolation/i }),
    ).not.toBeInTheDocument();
  });

  it("never submits or offers a grant while host preflight is pending", async () => {
    const user = userEvent.setup();
    const onSubmit = vi.fn();
    const preflight = vi.fn(
      (_path: string) =>
        new Promise<PathPreflightResult>(() => {
          // Never resolves before the operator sends.
        }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={onSubmit}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "read /Users/me/notes/spec.md",
    );
    expect(screen.getByText("Checking host policy…")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Send" }));
    expect(onSubmit).toHaveBeenCalledTimes(1);
    expect(onSubmit.mock.calls[0]?.[0]).not.toHaveProperty(
      "confirmedPathGrants",
    );
  });

  it("shows blocked paths without an Allow RO control", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "Credential stores and private keys are permanently blocked.",
      }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "read /opt/secret/file",
    );
    await waitFor(() => expect(preflight).toHaveBeenCalled());
    expect(screen.getByText("Blocked by host policy")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Allow RO" }),
    ).not.toBeInTheDocument();
  });

  it("does not preflight extension tokens as filesystem paths", async () => {
    const user = userEvent.setup();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: null,
        allowed: false,
        is_directory: false,
        rule: "blocked",
        reason: "path does not exist",
      }),
    );
    render(
      <Composer
        thread={threadFixture}
        descriptor={makeHostDescriptor({
          capabilities: {
            workspace_isolation: true,
            session_path_grants: true,
            sandbox_backend: "seatbelt",
          },
        })}
        running={false}
        onSubmit={vi.fn()}
        accessScope={scopeFixture()}
        onPreflightPath={preflight}
      />,
    );
    await user.type(
      screen.getByRole("textbox", { name: "Message" }),
      "use @skill:worker and @command:review",
    );
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(preflight).not.toHaveBeenCalled();
    expect(
      screen.queryByText("Blocked by host policy"),
    ).not.toBeInTheDocument();
  });

  it("keeps modal Add disabled while custom path preflight is pending and blocked", async () => {
    const user = userEvent.setup();
    const onAddPathGrant = vi.fn();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> =>
        path.includes("allowed")
          ? {
              requested_path: path,
              canonical_path: path,
              allowed: true,
              is_directory: true,
              rule: "grantable",
              reason: null,
            }
          : {
              requested_path: path,
              canonical_path: null,
              allowed: false,
              is_directory: false,
              rule: "blocked",
              reason: "blocked path",
            },
    );
    render(
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[]}
        sshAgentAccess={false}
        workspaceRoot={null}
        onAddPathGrant={onAddPathGrant}
        onPreflightPath={preflight}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Custom path" });
    await user.type(input, "/Users/me/allowed");
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
    expect(screen.getByText("Checking path…")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Add" })).toBeEnabled(),
    );
    await user.click(screen.getByRole("button", { name: "Add" }));
    expect(onAddPathGrant).toHaveBeenCalledWith(
      "/Users/me/allowed",
      "read_only",
      "pre_grant_panel",
    );

    await user.type(input, "/Users/me/blocked");
    await screen.findByText("Blocked by host policy: blocked path");
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
  });

  it("keeps modal Add disabled when custom path preflight reports already covered", async () => {
    const user = userEvent.setup();
    const onAddPathGrant = vi.fn();
    const preflight = vi.fn(
      async (path: string): Promise<PathPreflightResult> => ({
        requested_path: path,
        canonical_path: path,
        allowed: true,
        is_directory: true,
        rule: "already_covered",
        reason: null,
      }),
    );
    render(
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[scopeFixture().grants[0]]}
        sshAgentAccess={false}
        workspaceRoot={null}
        onAddPathGrant={onAddPathGrant}
        onPreflightPath={preflight}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Custom path" });
    await user.type(input, "/Users/me/projects/backend/covered");
    await screen.findByText("Already in the current session scope.");
    expect(screen.getByRole("button", { name: "Add" })).toBeDisabled();
    await user.click(screen.getByRole("button", { name: "Add" }));
    expect(onAddPathGrant).not.toHaveBeenCalled();
  });
});

describe("session capability normalization", () => {
  it("maps legacy capability ids onto the new ids in canonical order", () => {
    expect(
      normalizeSessionCapabilities([
        "dev_caches",
        "unknown",
        "ssh_agent",
        "terminal",
      ]),
    ).toEqual(["signing", "terminal", "dev_tools"]);
    expect(
      scopeSessionCapabilities({
        capabilities: ["dev_caches"],
        ssh_agent_access: true,
      }),
    ).toEqual(["signing", "dev_tools"]);
  });

  it("renders legacy capability scopes against the new capability rows", async () => {
    const user = userEvent.setup();
    render(
      <AccessScopeSection
        scope={scopeFixture({ capabilities: ["ssh_agent", "dev_caches"] })}
      />,
    );
    await user.click(
      screen.getByRole("tab", { name: "Session Capabilities (2/10)" }),
    );
    expect(
      screen.getByRole("switch", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByRole("switch", { name: "Development Tools" }),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("modal derives signing from the legacy flag and shows risk badges", async () => {
    const user = userEvent.setup();
    const onSetCapability = vi.fn();
    render(
      <AuthorizedPathsModal
        open
        onOpenChange={vi.fn()}
        grants={[]}
        sshAgentAccess
        workspaceRoot={null}
        onSetCapability={onSetCapability}
      />,
    );
    expect(
      screen.getByRole("button", { name: "Signing & Keys" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByText(
        "On: ~/.ssh config and keys, ssh-agent and gpg-agent signing.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText("Private keys blocked")).not.toBeInTheDocument();
    expect(screen.getAllByText("High risk")).toHaveLength(3);
    await user.click(screen.getByRole("button", { name: "Signing & Keys" }));
    expect(onSetCapability).toHaveBeenCalledWith("signing", false);
  });
});
