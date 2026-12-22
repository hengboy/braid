import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { QuestionnaireFields } from "../components/agentic/questionnaire-card";

/** One pending structured question with the payload under test. */
function questionApproval(payload: unknown): Approval {
  return {
    approval_id: "approval-steps",
    thread_id: "thread-steps",
    turn_id: "turn-steps",
    kind: "user_input_question",
    status: "pending",
    request: { tool_name: null, command: null, payload },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
}

function renderFields(payload: unknown) {
  const onRespond = vi.fn<(decision: ApprovalDecision) => void>();
  render(
    <QuestionnaireFields
      approval={questionApproval(payload)}
      onRespond={onRespond}
    />,
  );
  return onRespond;
}

/** Option rows keep their visible ordinal in document order. */
function optionRows(): HTMLElement[] {
  return screen
    .getAllByRole("button")
    .filter((button) => button.hasAttribute("aria-pressed"));
}

describe("questionnaire steps", () => {
  it("lists every option on its own numbered row and marks the recommendation", () => {
    renderFields({
      questions: [
        {
          header: "Target",
          question: "Where should this deploy?",
          options: [
            { label: "Staging", description: "Fastest feedback" },
            { label: "Production", description: "Live traffic" },
          ],
        },
      ],
    });

    const rows = optionRows();
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("1");
    expect(rows[0]).toHaveTextContent("Staging");
    expect(rows[0]).toHaveTextContent("Fastest feedback");
    expect(rows[1]).toHaveTextContent("2");
    expect(rows[1]).toHaveTextContent("Production");
    // The first option is the recommendation when the payload names none.
    expect(
      within(rows[0] as HTMLElement).getByText("Recommended"),
    ).toBeVisible();
    expect(
      within(rows[1] as HTMLElement).queryByText("Recommended"),
    ).toBeNull();
    // The custom-answer row continues the ordinals.
    expect(screen.getByPlaceholderText("Custom answer")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
  });

  it("keeps an explicit recommendation instead of the first option", () => {
    renderFields({
      questions: [
        {
          text: "Which cache?",
          options: [{ label: "Memory" }, { label: "Redis", recommended: true }],
        },
      ],
    });
    const rows = optionRows();
    expect(
      within(rows[0] as HTMLElement).queryByText("Recommended"),
    ).toBeNull();
    expect(
      within(rows[1] as HTMLElement).getByText("Recommended"),
    ).toBeVisible();
  });

  it("answers one question at a time and only submits from the last step", async () => {
    const user = userEvent.setup();
    const onRespond = renderFields({
      questions: [
        { text: "First question", options: ["Alpha", "Beta"] },
        { text: "Second question", options: ["Gamma"] },
      ],
    });

    // Only the current question is on screen, with its step counter.
    expect(screen.getByText("First question")).toBeInTheDocument();
    expect(screen.queryByText("Second question")).toBeNull();
    expect(screen.getByText("Question 1 of 2")).toBeInTheDocument();

    const next = screen.getByRole("button", { name: "Next" });
    // A required question answers nothing until the reader picks something.
    expect(next).toBeDisabled();
    await user.click(next);
    expect(onRespond).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Alpha" }));
    await user.click(screen.getByRole("button", { name: "Next" }));
    expect(onRespond).not.toHaveBeenCalled();
    expect(screen.getByText("Second question")).toBeInTheDocument();
    expect(screen.getByText("Question 2 of 2")).toBeInTheDocument();

    // Going back keeps the first answer.
    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.getByRole("button", { name: "Alpha" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await user.click(screen.getByRole("button", { name: "Next" }));

    await user.click(screen.getByRole("button", { name: "Gamma" }));
    await user.click(screen.getByRole("button", { name: "Submit" }));
    expect(onRespond).toHaveBeenCalledWith(
      expect.objectContaining({
        outcome: "answered",
        answer: "Alpha",
        answers: ["Alpha", "Gamma"],
      }),
    );
  });

  it("submits a typed custom answer instead of the offered option", async () => {
    const user = userEvent.setup();
    const onRespond = renderFields({
      questions: [
        {
          text: "Which branch?",
          options: [{ label: "main", value: "refs/heads/main" }],
        },
      ],
    });

    await user.click(screen.getByRole("button", { name: "main" }));
    expect(screen.getByRole("button", { name: "main" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByPlaceholderText("Custom answer")).toHaveValue("");

    await user.type(screen.getByPlaceholderText("Custom answer"), "hotfix");
    expect(screen.getByRole("button", { name: "main" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
    await user.click(screen.getByRole("button", { name: "Submit" }));
    expect(onRespond).toHaveBeenCalledWith(
      expect.objectContaining({ outcome: "answered", answer: "hotfix" }),
    );
  });

  it("hides the custom row when the provider opts out with isOther false", () => {
    renderFields({
      questions: [
        { text: "Which region?", isOther: false, options: ["eu", "us"] },
      ],
    });
    expect(screen.queryByPlaceholderText("Custom answer")).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(optionRows()).toHaveLength(2);
  });

  it("keeps a typed row on a question that offers no answers", () => {
    renderFields({
      questions: [
        { text: "What should it be called?", isOther: false, options: [] },
      ],
    });
    expect(screen.getByPlaceholderText("Type your answer")).toBeInTheDocument();
    expect(screen.getByText("Free text")).toBeVisible();
    expect(optionRows()).toHaveLength(0);
  });

  it.each([
    [
      "Claude single-select",
      {
        question: "Which scope should this use?",
        multiSelect: false,
        options: ["Both", "One"],
      },
      "Single choice",
    ],
    [
      "Claude multi-select",
      {
        question: "Which features?",
        multiSelect: true,
        options: ["Grab", "Draw"],
      },
      "Multiple choice",
    ],
    [
      "Codex request_user_input",
      {
        id: "q0",
        header: "Scope",
        question: "Which scope should this use?",
        isOther: true,
        options: [{ label: "Both", description: "Run both paths" }],
      },
      "Single choice",
    ],
    [
      "Codex MCP elicitation array",
      {
        id: "targets",
        text: "Targets",
        multiSelect: true,
        options: ["staging", "production"],
      },
      "Multiple choice",
    ],
    [
      "OpenCode single field",
      {
        key: "name",
        type: "string",
        label: "Name",
        options: ["Alice", "Bob"],
      },
      "Single choice",
    ],
    [
      "OpenCode multiselect field",
      {
        key: "scope",
        type: "multiselect",
        label: "Scope",
        options: ["both", "each"],
      },
      "Multiple choice",
    ],
    [
      "Antigravity single-select question",
      {
        id: "q1",
        text: "Which architecture?",
        multiSelect: false,
        isOther: true,
        options: [
          { value: "opt_a", label: "Option A" },
          { value: "opt_b", label: "Option B" },
        ],
      },
      "Single choice",
    ],
    [
      "Antigravity multi-select question",
      {
        id: "q2",
        text: "Which features?",
        multiSelect: true,
        isOther: true,
        options: [
          { value: "grab", label: "grab" },
          { value: "draw", label: "draw" },
        ],
      },
      "Multiple choice",
    ],
  ])("labels %s with its selection mode", (_name, field, label) => {
    renderFields({ questions: [field] });
    expect(screen.getByText(label)).toBeVisible();
  });

  it("keeps the custom write-in row on a folded Antigravity question", () => {
    renderFields({
      questions: [
        {
          id: "q1",
          text: "Which architecture?",
          multiSelect: false,
          isOther: true,
          options: [
            { value: "opt_a", label: "Option A" },
            { value: "opt_b", label: "Option B" },
          ],
        },
      ],
    });
    expect(screen.getByText("Single choice")).toBeVisible();
    expect(screen.getByPlaceholderText("Custom answer")).toBeInTheDocument();
  });
});
