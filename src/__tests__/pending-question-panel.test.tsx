import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { PendingQuestionPanel } from "../components/agentic/pending-question-panel";

function questionApproval(): Approval {
  return {
    approval_id: "approval-panel",
    thread_id: "thread-panel",
    turn_id: "turn-panel",
    kind: "user_input_question",
    status: "pending",
    request: {
      tool_name: null,
      command: null,
      payload: {
        questions: [
          {
            text: "Where should this deploy?",
            options: ["Staging", "Production"],
          },
        ],
      },
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
}

describe("pending question panel", () => {
  it("collapses and expands while keeping the current answer", async () => {
    const user = userEvent.setup();
    const onRespond = vi.fn<(decision: ApprovalDecision) => void>();
    render(
      <PendingQuestionPanel
        approval={questionApproval()}
        onRespond={onRespond}
      />,
    );

    const collapse = screen.getByRole("button", {
      name: "Collapse question panel",
    });
    expect(collapse).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByPlaceholderText("Custom answer")).toBeVisible();

    await user.click(screen.getByRole("button", { name: "Staging" }));
    expect(screen.getByRole("button", { name: "Staging" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    await user.click(collapse);
    const expand = screen.getByRole("button", {
      name: "Expand question panel",
    });
    expect(expand).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByPlaceholderText("Custom answer")).not.toBeVisible();
    expect(screen.getByTitle("Where should this deploy?")).toBeInTheDocument();

    await user.click(expand);
    expect(
      screen.getByRole("button", { name: "Collapse question panel" }),
    ).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByPlaceholderText("Custom answer")).toBeVisible();
    expect(screen.getByRole("button", { name: "Staging" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(onRespond).not.toHaveBeenCalled();
  });
});
