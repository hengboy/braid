import type {
  Project,
  ToolCallProgress,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";
import {
  approval,
  choosePermissions,
  createFakeClient,
  dispatched,
  expectDetail,
  expectSelectedMode,
  fieldProgressText,
  hostDescriptor,
  hotSnapshot,
  openPermissions,
  openThread,
  PERMISSION_DESCRIPTIONS,
  PERMISSION_MODE_NAMES,
  permissionSegments,
  permissionsPopover,
  persistedTurn,
  project,
  questionHistoryActivity,
  questionnairePanel,
  renderApp,
  seedThread,
  selectOptionWithKeyboard,
  snapshotFor,
  startNoProjectDraft,
  thread,
  tryActivate,
  turn,
  twoFieldQuestionApproval,
} from "./support/app-flow-harness";

describe("Braid workbench app flow — part 3", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("AC-019 multi-question panel blocks blanks and submits ordered answers", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [twoFieldQuestionApproval()],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const panel = questionnairePanel();
    const first = await within(panel).findByText(
      "Which environment should deploy?",
    );
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    // The timeline shows a read-only waiting row while the sticky panel above
    // the composer remains the sole interactive form for submitting answers.
    const pendingRow = timeline.querySelector("[data-user-input-pending]");
    expect(pendingRow).not.toBeNull();
    expect(pendingRow?.textContent).toContain("Waiting for your input");
    expect(pendingRow?.textContent).toContain(
      "Which environment should deploy?",
    );
    expect(
      within(pendingRow as HTMLElement).queryByRole("button", {
        name: /next|submit|answer/i,
      }),
    ).toBeNull();

    expect(panel.contains(first)).toBe(true);
    expect(panel.textContent).toContain("Production");
    expect(panel.textContent).toContain("QA");
    // Only the current question is shown; the second step arrives later.
    expect(panel.textContent).not.toContain("Explain the rollout rationale");
    const composer = screen.getByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    expect(
      panel.compareDocumentPosition(composer) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // A blank required answer never advances to the next question.
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
    expect(panel.textContent).toContain("Which environment should deploy?");

    await selectOptionWithKeyboard(user, panel, "Production");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    // Answering the first question must not resolve the whole request before
    // the second one is answered.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
    expect(
      await screen.findByText("Explain the rollout rationale"),
    ).toBeInTheDocument();

    const rationale = within(panel).getByRole("textbox");
    // A whitespace-only free-text answer is still blank and never submits.
    await user.type(rationale, "   ");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    expect(dispatched(client, "approval_respond")).toHaveLength(0);

    await user.clear(rationale);
    await user.type(rationale, "because it is safe  ");
    await user.click(
      within(panel).getByRole("button", { name: /next|submit|answer/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({
          outcome: "answered",
          answers: ["prod", "because it is safe"],
        }),
      }),
    );
  });

  it("AC-019 a multi-select field submits every toggled option as one group", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [
          approval({
            kind: "user_input_question",
            request: {
              tool_name: null,
              command: null,
              payload: {
                questions: [
                  {
                    id: "hooks",
                    text: "Which hook families should apply?",
                    required: true,
                    multiSelect: true,
                    options: [
                      { label: "Session", value: "session" },
                      { label: "Turn", value: "turn" },
                      { label: "Git", value: "git" },
                    ],
                  },
                ],
              },
            },
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");

    const panel = questionnairePanel();
    const scope = within(panel);
    const question = await scope.findByText(
      "Which hook families should apply?",
    );
    expect(question).toBeInTheDocument();
    // Toggling two options keeps both, and a third click on one of them removes only that one.
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(scope.getByRole("button", { name: "Turn" }));
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(scope.getByRole("button", { name: "Session" }));
    await user.click(
      scope.getByRole("button", { name: /submit|answer|send/i }),
    );

    await waitFor(() =>
      expect(dispatched(client, "approval_respond")).toHaveLength(1),
    );
    expect(dispatched(client, "approval_respond")[0]).toEqual(
      expect.objectContaining({
        approval_id: "approval-1",
        decision: expect.objectContaining({
          outcome: "answered",
          answers: ["session"],
          answers_grouped: [["session", "turn"]],
        }),
      }),
    );
  });

  it("AC-020 answered questions appear as the reader's reply bubble", async () => {
    const _user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      {},
      {
        turns: [
          turn({
            status: "completed",
            assistant_message: "deployed",
            finished_at: 2,
          }),
        ],
      },
    );
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("hello");
    act(() => {
      client.emit({
        seq: 40,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    // A resolved question is the reader's own reply, so it is a user bubble in
    // the conversation rather than a separate question widget.
    const reply = await waitFor(() => {
      const node = document.querySelector("[data-question-reply]");
      expect(node).not.toBeNull();
      return node as HTMLElement;
    });
    expect(reply.getAttribute("data-message-author")).toBe("user");
    expect(document.querySelectorAll("[data-question-reply]")).toHaveLength(1);
    expect(reply.textContent).toContain("Which environment should deploy?");
    expect(reply.textContent).toContain("Explain the rollout rationale");
    expect(reply.textContent).toContain("prod");
    expect(reply.textContent).toContain("because it is safe");
    // Only submitted answers are shown; an unresolved draft never survives.
    expect(document.body.textContent).not.toContain("draft");
  });

  it("AC-020 external resolution closes the panel and adds one reply bubble", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const pending = twoFieldQuestionApproval();
    seedThread(
      client,
      { status: "waiting_approval" },
      {
        turns: [turn({ status: "completed", finished_at: 2 })],
        approvals: [pending],
      },
    );
    client.http.listThreads.mockResolvedValue([
      thread({ status: "waiting_approval" }),
    ]);

    renderApp(client);
    await openThread("Auth refactor");
    await screen.findByText("Which environment should deploy?");
    expect(fieldProgressText()).not.toBeNull();

    act(() => {
      client.emit({
        seq: 50,
        stream_id: "thread:thread-1",
        event: {
          type: "approval_resolved",
          approval: {
            ...pending,
            status: "answered",
            decision: {
              outcome: "answered",
              modified_input: null,
              answer: null,
              answers: ["prod", "because it is safe"],
            },
            resolved_at: 4,
          },
        },
      });
      client.emit({
        seq: 51,
        stream_id: "thread:thread-1",
        event: { type: "activity", activity: questionHistoryActivity() },
      });
    });

    await waitFor(() => expect(fieldProgressText()).toBeNull());
    // The answer appears once, as the reader's own reply bubble.
    const reply = await waitFor(() => {
      const node = document.querySelector("[data-question-reply]");
      expect(node).not.toBeNull();
      return node as HTMLElement;
    });
    expect(document.querySelectorAll("[data-question-reply]")).toHaveLength(1);
    expect(reply.textContent).toContain("because it is safe");
    // The panel's draft was never submitted: another client resolved it first.
    expect(dispatched(client, "approval_respond")).toHaveLength(0);
  });

  it("queue_held_and_interrupted_and_auth_alerts_render", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-queue", title: "Queued work", queue_held: true },
      {
        queued: [
          turn({
            thread_id: "thread-queue",
            turn_id: "q1",
            status: "queued",
            user_message: { text: "one", attachments: [] },
          }),
          turn({
            thread_id: "thread-queue",
            turn_id: "q2",
            status: "queued",
            user_message: { text: "two", attachments: [] },
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-stopped",
      title: "Stopped work",
      status: "interrupted",
    });
    seedThread(client, {
      thread_id: "thread-auth",
      title: "Auth work",
      status: "auth_required",
    });
    client.http.listThreads.mockResolvedValue([
      thread({
        thread_id: "thread-queue",
        title: "Queued work",
        queue_held: true,
      }),
      thread({
        thread_id: "thread-stopped",
        title: "Stopped work",
        status: "interrupted",
      }),
      thread({
        thread_id: "thread-auth",
        title: "Auth work",
        status: "auth_required",
      }),
    ]);

    renderApp(client);

    await openThread("Queued work");
    expect(await screen.findByText("Queued")).toBeInTheDocument();
    // A queued row's own control deletes it; the header no longer renders a
    // Save/Cancel pair beside an inline title editor.
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(
      within(
        screen.getByRole("region", { name: /queued turns/i }),
      ).getAllByRole("button", { name: "Delete" }).length,
    ).toBeGreaterThan(0);
    expect(
      screen.getByRole("button", { name: "Resume queue" }),
    ).toBeInTheDocument();

    // Selecting a sidebar thread swaps the workspace to that thread.
    const sidebar = screen.getByRole("complementary", { name: /projects/i });
    await user.click(
      within(sidebar).getByRole("button", { name: "Stopped work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Turn interrupted"),
    ).toBeInTheDocument();
    await user.click(
      within(sidebar).getByRole("button", { name: "Auth work" }),
    );
    expect(
      within(
        screen.getByRole("region", { name: /thread workspace/i }),
      ).getByText("Provider sign-in required"),
    ).toBeInTheDocument();
  });

  it("expands_spilled_blob_output", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const sha = "a".repeat(64);
    const tool: ToolCallProgress = {
      tool_call_id: "tool-1",
      name: "shell",
      status: "completed",
      output_preview: "long output truncated...",
      blob_sha256: sha,
    };
    const hot: TurnHotSnapshot = {
      turn_id: "turn-1",
      delta_seq: 1,
      base_seq: 0,
      text: "running command",
      reasoning: "",
      active_tools: [tool],
      approx_bytes: 100,
      overflow_blob_sha256: null,
      overflow_truncated: false,
    };
    seedThread(client, { status: "working" }, { turns: [turn()], hot });
    client.http.listThreads.mockResolvedValue([thread({ status: "working" })]);

    renderApp(client);

    await openThread("Auth refactor");
    // The live work fold starts collapsed, so expand it before reaching the
    // spilled output entry it holds.
    await user.click(await screen.findByRole("button", { name: /^Working/ }));
    await user.click(
      await screen.findByRole("button", { name: "Expand output" }),
    );
    await waitFor(() => expect(client.http.getBlob).toHaveBeenCalledWith(sha));
    expect(
      await screen.findByText("spilled blob content here"),
    ).toBeInTheDocument();
  });

  it("pair_dialog_pairs_on_web", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();

    renderApp(client);

    await user.type(await screen.findByLabelText("Pairing code"), "ABCD-EFGH");
    await user.click(screen.getByRole("button", { name: "Pair" }));

    await waitFor(() =>
      expect(client.http.pair).toHaveBeenCalledWith(
        expect.objectContaining({ pairing_code: "ABCD-EFGH" }),
      ),
    );
    const stored = Array.from({ length: localStorage.length }, (_, index) =>
      localStorage.getItem(localStorage.key(index) ?? ""),
    );
    expect(stored.some((value) => value?.includes("super-secret-token"))).toBe(
      false,
    );
  });

  it("loads projects and selected project threads without invalidating on streamed deltas", async () => {
    const client = createFakeClient();
    const projectA = project();
    const projectB: Project = {
      ...project(),
      project_id: "proj-2",
      name: "other",
    };
    const alpha = thread({
      thread_id: "thread-alpha",
      project_id: "proj-1",
      title: "Alpha thread",
    });
    const beta = thread({
      thread_id: "thread-beta",
      project_id: "proj-2",
      title: "Beta thread",
    });
    client.http.listProjects.mockResolvedValue([projectA, projectB]);
    client.http.listThreads.mockImplementation(async (id: string) =>
      id === "proj-1" ? [alpha] : [beta],
    );
    client.store.setHostDescriptor(client.hostId, hostDescriptor());

    renderApp(client);

    await waitFor(() => expect(client.http.listProjects).toHaveBeenCalled());
    await waitFor(() =>
      expect(client.http.listThreads).toHaveBeenCalledWith("proj-1"),
    );
    expect(
      await screen.findByRole("button", { name: "Alpha thread" }),
    ).toBeInTheDocument();
    expect(
      await screen.findByRole("button", { name: "Beta thread" }),
    ).toBeInTheDocument();
    await openThread("Alpha thread");

    const projectFetches = client.http.listProjects.mock.calls.length;
    const threadFetches = client.http.listThreads.mock.calls.length;
    act(() => {
      client.emit({
        seq: 5,
        stream_id: "thread:thread-alpha",
        event: {
          type: "text_delta",
          thread_id: "thread-alpha",
          turn_id: "turn-1",
          delta_seq: 1,
          text: "streamed delta",
        },
      });
    });
    expect(await screen.findByText("streamed delta")).toBeInTheDocument();
    expect(client.http.listProjects).toHaveBeenCalledTimes(projectFetches);
    expect(client.http.listThreads).toHaveBeenCalledTimes(threadFetches);
  });

  it("hydrates a persisted historical turn from the subscribe snapshot", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(client, {
      thread_id: "thread-history",
      title: "History",
      status: "idle",
    });
    const toolSha = "b".repeat(64);
    const overflowSha = "c".repeat(64);
    const historical = persistedTurn({
      thread_id: "thread-history",
      turn_id: "turn-history",
      user_message: { text: "what changed?", attachments: [] },
      tool_calls: [
        {
          tool_call_id: "tool-preview",
          name: "read_file",
          status: "completed",
          output_preview: "first lines of the file",
          blob_sha256: null,
        },
        {
          tool_call_id: "tool-blob",
          name: "shell",
          status: "completed",
          output_preview: "truncated tool output",
          blob_sha256: toolSha,
        },
      ],
      assistant_blob_sha256: overflowSha,
    });
    client.subscribeThread.mockResolvedValue(
      snapshotFor(seeded, {
        turns: [historical],
        committedSeq: 3,
        hot: hotSnapshot({ turn_id: "turn-history" }),
      }),
    );
    client.http.listThreads.mockResolvedValue([seeded]);

    renderApp(client);

    await openThread("History");
    expect(
      await screen.findByText(
        "Three modules were refactored with rollback support.",
      ),
    ).toBeInTheDocument();
    // Reasoning renders as its own collapsed ThoughtRow directly in the
    // timeline while tool entries stay folded inside the work-group disclosure.
    const historyRoot = document.querySelector(
      '[data-turn-id="turn-history"]',
    ) as HTMLElement | null;
    expect(historyRoot).not.toBeNull();
    const thoughtDetails = historyRoot?.querySelector(
      "details[data-work-reasoning]",
    ) as HTMLDetailsElement | null;
    expect(thoughtDetails).not.toBeNull();
    expect(thoughtDetails?.open).toBe(false);
    expect(
      screen.getByText(
        "Chose the reversible design after comparing two options.",
      ),
    ).toBeInTheDocument();
    const summary = within(historyRoot as HTMLElement).getByRole("button", {
      name: /work log|work summary|tool activity|tool calls|tools|activities/i,
    });
    await user.click(summary);
    expect(screen.getByText("first lines of the file")).toBeInTheDocument();

    for (const button of screen
      .getAllByRole("button")
      .filter((candidate) =>
        /expand output|full output|overflow/i.test(candidate.textContent ?? ""),
      )) {
      await user.click(button);
    }
    await waitFor(() => {
      expect(client.http.getBlob).toHaveBeenCalledWith(toolSha);
      expect(client.http.getBlob).toHaveBeenCalledWith(overflowSha);
    });
  });

  it("keeps persisted assistant text across re-render and thread switches", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(
      client,
      { thread_id: "thread-a", title: "Alpha", status: "idle" },
      {
        turns: [
          persistedTurn({
            thread_id: "thread-a",
            turn_id: "turn-a",
            assistant_message: "Durable reply text survives reload.",
          }),
        ],
      },
    );
    seedThread(client, {
      thread_id: "thread-b",
      title: "Beta",
      status: "idle",
    });
    client.http.listThreads.mockResolvedValue([
      thread({ thread_id: "thread-a", title: "Alpha", status: "idle" }),
      thread({ thread_id: "thread-b", title: "Beta", status: "idle" }),
    ]);

    const mounted = renderApp(client);
    await openThread("Alpha");
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    mounted.unmount();
    renderApp(client);
    await openThread("Alpha");
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(
      screen.queryByText("Durable reply text survives reload."),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Alpha" }));
    expect(
      await screen.findByText("Durable reply text survives reload."),
    ).toBeInTheDocument();
  });

  it("keeps interaction mode normal across permission-mode changes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    await choosePermissions(user, "Full Access");
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "first message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "full_access",
      }),
    );

    // The first send opens the created conversation; return to the No Project
    // draft before submitting the second message. Plan mode is absent from the
    // combined composer, so mode changes keep interaction_mode normal.
    await screen.findByRole("heading", { name: "Auth refactor" });
    await startNoProjectDraft(user);

    await choosePermissions(user, "Supervised");
    expect(
      screen.getByRole("button", { name: "Local Permissions" }),
    ).toHaveTextContent("Supervised");
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "second message",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "supervised",
      }),
    );
  });

  it("shows four permission slots with one detail block and submits the selected mode", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, { status: "idle" });

    renderApp(client);

    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    expect(screen.getByText("Local Permissions")).toBeInTheDocument();
    // Every mode keeps its own row with its icon, name and description, so the
    // list carries all four explanations at once and a row never changes the
    // panel's height.
    for (const name of PERMISSION_MODE_NAMES) {
      expect(permissionsPopover()).toHaveTextContent(
        PERMISSION_DESCRIPTIONS[name],
      );
    }
    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const allButtons: HTMLElement[] = Array.from(
      document.querySelectorAll("button"),
    );
    const positions = segments.map((segment) => allButtons.indexOf(segment));
    expect(
      positions.every((position, index) =>
        index === 0 ? true : position > positions[index - 1],
      ),
    ).toBe(true);
    expectSelectedMode("Supervised");
    expectDetail("Supervised", PERMISSION_DESCRIPTIONS.Supervised);

    segments[2].focus();
    expect(document.activeElement).toBe(segments[2]);
    // Every row keeps its own description, so focusing another row neither
    // hides that copy nor changes which mode is selected.
    expectSelectedMode("Supervised");
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.click(segments[1]);
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(screen.queryByText("Local Permissions")).not.toBeInTheDocument();
    await openPermissions(user);
    expectSelectedMode("Auto-Accept Edits");
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "mode one",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "auto_accept_edits",
        interaction_mode: "normal",
      }),
    );

    await screen.findByRole("heading", { name: "Auth refactor" });
    await startNoProjectDraft(user);

    await choosePermissions(user, "Auto");
    expect(trigger).toHaveTextContent("Auto");
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "mode two",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(2),
    );
    expect(dispatched(client, "message_submit")[1]).toEqual(
      expect.objectContaining({
        permission_mode: "auto",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders a focusable disabled Auto slot for a provider without Auto", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const opencode = descriptor.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    if (!opencode) {
      throw new Error("fixture opencode provider missing");
    }
    opencode.capabilities.permission_modes = [
      "supervised",
      "auto_accept_edits",
      "full_access",
    ];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "opencode", model: "opencode-model-1" });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    const auto = segments[2];
    expect(auto).toHaveAttribute("aria-disabled", "true");
    auto.focus();
    expect(document.activeElement).toBe(auto);
    expect(screen.getByText(/does not offer Auto/i)).toBeInTheDocument();
    await user.hover(auto);
    expect(screen.getByText(/does not offer Auto/i)).toBeInTheDocument();

    await tryActivate(user, auto);
    expectSelectedMode("Supervised");
    expect(trigger).toHaveTextContent("Supervised");

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "opencode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("renders four focusable-disabled slots for an older peer without permission_modes", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    delete (acp.capabilities as unknown as Record<string, unknown>)
      .permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    for (const index of [1, 2]) {
      expect(segments[index]).toHaveAttribute("aria-disabled", "true");
      segments[index].focus();
      expect(document.activeElement).toBe(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await user.hover(segments[index]);
      expect(
        screen.getAllByText(/does not support|not supported|unavailable/i)
          .length,
      ).toBeGreaterThan(0);
      await tryActivate(user, segments[index]);
      expectSelectedMode("Supervised");
    }
    expect(segments[0]).not.toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "fallback submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("falls back to two supported slots with a stored-mode notice on an empty declaration", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const acp = descriptor.available_providers.find(
      (provider) => provider.provider_id === "acp-custom",
    );
    if (!acp) {
      throw new Error("fixture acp provider missing");
    }
    acp.capabilities.permission_modes = [];
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, {
      provider: "acp-custom",
      model: "acp-custom-model-1",
      permission_mode: "auto",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Supervised");
    await openPermissions(user);

    const segments = permissionSegments();
    expect(segments).toHaveLength(4);
    expect(segments[1]).toHaveAttribute("aria-disabled", "true");
    expect(segments[2]).toHaveAttribute("aria-disabled", "true");
    expect(segments[3]).not.toHaveAttribute("aria-disabled", "true");
    expect(permissionsPopover().textContent).toMatch(/does not support/i);
    expect(permissionsPopover().textContent).toMatch(/Supervised/);
    expect(screen.queryByText(/Plan mode|· Plan/)).not.toBeInTheDocument();

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "empty declaration submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("treats unknown permission modes as Supervised and keeps four aligned slots", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const descriptor = hostDescriptor();
    const codex = descriptor.available_providers.find(
      (provider) => provider.provider_id === "codex",
    );
    if (!codex) {
      throw new Error("fixture codex provider missing");
    }
    codex.capabilities.permission_modes = [
      "supervised",
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, descriptor);
    seedThread(client, { provider: "codex", model: "codex-model-1" });

    renderApp(client);
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(
      screen.queryByRole("button", { name: /future_mode/i }),
    ).not.toBeInTheDocument();

    // A declaration with no recognized mode still keeps Supervised + Full
    // access as the usable pair and preserves every slot.
    codex.capabilities.permission_modes = [
      "future_mode",
    ] as unknown as typeof codex.capabilities.permission_modes;
    client.store.setHostDescriptor(client.hostId, { ...descriptor });
    await user.keyboard("{Escape}");
    await openPermissions(user);
    expect(permissionSegments()).toHaveLength(4);
    expectSelectedMode("Supervised");
    expect(permissionSegments()[3]).not.toHaveAttribute(
      "aria-disabled",
      "true",
    );
    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "unknown mode submit",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        permission_mode: "supervised",
        interaction_mode: "normal",
      }),
    );
  });

  it("initializes a stored supported mode and submits a persisted plan thread as normal", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    seedThread(client, {
      status: "idle",
      permission_mode: "auto_accept_edits",
      interaction_mode: "plan",
    });
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);
    await openThread("Auth refactor");
    const trigger = screen.getByRole("button", { name: "Local Permissions" });
    expect(trigger).toHaveTextContent("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);
    await openPermissions(user);
    expect(permissionsPopover().textContent).not.toMatch(/does not support/i);
    expectSelectedMode("Auto-Accept Edits");
    expect(document.body.textContent).not.toMatch(/Plan mode|· Plan/);

    await user.type(
      screen.getByPlaceholderText(
        "Ask anything, @ to mention, / for skills and commands",
      ),
      "plan with auto edits",
    );
    await user.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() =>
      expect(dispatched(client, "message_submit")).toHaveLength(1),
    );
    expect(dispatched(client, "message_submit")[0]).toEqual(
      expect.objectContaining({
        interaction_mode: "normal",
        permission_mode: "auto_accept_edits",
      }),
    );
  });

  it("loads older turns when the timeline nears the top", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = thread({
      thread_id: "thread-older",
      title: "Older history",
      status: "idle",
    });
    const windowTurns = Array.from({ length: 4 }, (_, index) =>
      persistedTurn({
        thread_id: "thread-older",
        turn_id: `turn-${index + 21}`,
        ordinal: index + 21,
        created_at: index + 21,
        user_message: {
          text: `window prompt ${index + 21}`,
          attachments: [],
        },
      }),
    );
    client.store.setProjects(client.hostId, [project()]);
    client.store.setThreads(client.hostId, "proj-1", [seeded]);
    client.store.applySnapshot(client.hostId, seeded.thread_id, {
      thread: seeded,
      turns: windowTurns,
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      background_tasks: [],
      activities: [],
      agent_team_workers: [],
      agent_team_playbook_runs: [],
      thread_artifacts: [],
      replay_truncated: false,
      turns_truncated: true,
      oldest_turn_ordinal: 21,
      committed_seq: 2,
      hot: null,
    });
    client.http.listThreads.mockResolvedValue([seeded]);
    const olderTurns = Array.from({ length: 2 }, (_, index) =>
      persistedTurn({
        thread_id: "thread-older",
        turn_id: `turn-${index + 1}`,
        ordinal: index + 1,
        created_at: index + 1,
        user_message: { text: `older prompt ${index + 1}`, attachments: [] },
      }),
    );
    client.http.listTurns.mockResolvedValue(olderTurns);

    renderApp(client);
    await openThread("Older history");
    expect(await screen.findByText("window prompt 21")).toBeInTheDocument();
    const timeline = screen.getByTestId("virtual-timeline-scroll");
    Object.defineProperty(timeline, "scrollHeight", {
      configurable: true,
      value: 1000,
    });
    Object.defineProperty(timeline, "clientHeight", {
      configurable: true,
      value: 300,
    });
    await act(async () => {
      timeline.scrollTop = 10;
      fireEvent.scroll(timeline);
    });
    await waitFor(() =>
      expect(client.http.listTurns).toHaveBeenCalledWith("thread-older", {
        before_ordinal: 21,
        limit: 80,
      }),
    );
    expect(await screen.findByText("older prompt 1")).toBeInTheDocument();
  });

  it("renders a cached thread immediately while its background subscription is pending", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const alpha = thread({
      thread_id: "thread-alpha",
      title: "Alpha cached",
      status: "idle",
      updated_at: 20,
    });
    const beta = thread({
      thread_id: "thread-beta",
      title: "Beta cached",
      status: "idle",
      updated_at: 10,
    });
    client.store.setProjects(client.hostId, [project()]);
    client.store.setThreads(client.hostId, "proj-1", [alpha, beta]);
    client.store.applySnapshot(client.hostId, alpha.thread_id, {
      thread: alpha,
      turns: [
        persistedTurn({
          thread_id: "thread-alpha",
          turn_id: "turn-alpha",
          ordinal: 1,
          user_message: { text: "cached alpha prompt", attachments: [] },
        }),
      ],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      background_tasks: [],
      activities: [],
      agent_team_workers: [],
      agent_team_playbook_runs: [],
      thread_artifacts: [],
      replay_truncated: false,
      turns_truncated: false,
      committed_seq: 1,
      hot: null,
    });
    client.store.applySnapshot(client.hostId, beta.thread_id, {
      thread: beta,
      turns: [
        persistedTurn({
          thread_id: "thread-beta",
          turn_id: "turn-beta",
          ordinal: 1,
          user_message: { text: "cached beta prompt", attachments: [] },
        }),
      ],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      background_tasks: [],
      activities: [],
      agent_team_workers: [],
      agent_team_playbook_runs: [],
      thread_artifacts: [],
      replay_truncated: false,
      turns_truncated: false,
      committed_seq: 1,
      hot: null,
    });
    client.http.listThreads.mockResolvedValue([alpha, beta]);

    renderApp(client);
    await openThread("Alpha cached");
    await openThread("Beta cached");
    expect(await screen.findByText("cached beta prompt")).toBeInTheDocument();

    // The background repair of the cached thread never resolves, so only the
    // retained store slices can paint it.
    client.subscribeThread.mockImplementation(
      () => new Promise(() => undefined),
    );
    await user.click(
      await screen.findByRole("button", { name: "Alpha cached" }),
    );
    expect(await screen.findByText("cached alpha prompt")).toBeInTheDocument();
    expect(
      client.store.getState().hosts[client.hostId]?.recentThreadIds.at(-1),
    ).toBe("thread-alpha");
  });

  it("defaults follow-up behavior to queue", () => {
    const client = createFakeClient();
    expect(client.store.getState().followUpBehavior).toBe("queue");
  });
});
