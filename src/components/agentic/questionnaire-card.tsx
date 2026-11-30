import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { useState } from "react";
import { Button } from "../ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";

/** One answer a `user_input_question` payload offers. */
export type QuestionnaireOption = {
  /** Stable identifier the payload carried, when it had one. */
  id: string | null;
  /** Text the reader sees and picks. */
  label: string;
  /** Text submitted for this option. */
  value: string;
};

/** Question and answers read from one approval request. */
export type QuestionnaireContent = {
  question: string;
  options: QuestionnaireOption[];
};

const DEFAULT_QUESTION = "The agent needs an answer before it can continue.";

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0 ? value : null;
}

/**
 * Reads one option. A bare string is both its label and its submitted value; an
 * object may carry an id, a display label and the submitted value, and the
 * submitted value falls back to the id and then the label so a partially
 * shaped option still answers with something meaningful.
 */
function readOption(value: unknown): QuestionnaireOption | null {
  if (typeof value === "string") {
    return value.trim().length > 0 ? { id: null, label: value, value } : null;
  }
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const id = text(record.id);
  const label = text(record.label);
  const submitted = text(record.value);
  const resolvedLabel = label ?? submitted ?? id;
  if (!resolvedLabel) {
    return null;
  }
  return {
    id,
    label: resolvedLabel,
    value: submitted ?? id ?? resolvedLabel,
  };
}

function readOptions(value: unknown): QuestionnaireOption[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const options: QuestionnaireOption[] = [];
  for (const entry of value) {
    const option = readOption(entry);
    if (option) {
      options.push(option);
    }
  }
  return options;
}

/**
 * Reads the question and its options from an approval request. The provider
 * decides how the payload is worded, so the question falls back from the
 * payload text to the requested command or tool name, and the options may be
 * named `options` or `choices`.
 */
export function readQuestionnaire(approval: Approval): QuestionnaireContent {
  const payload = asRecord(approval.request.payload) ?? {};
  const question =
    text(payload.question) ??
    text(payload.prompt) ??
    text(payload.message) ??
    text(approval.request.command) ??
    text(approval.request.tool_name) ??
    DEFAULT_QUESTION;
  const offered = readOptions(payload.options);
  const options = offered.length > 0 ? offered : readOptions(payload.choices);
  return { question, options };
}

export type QuestionnaireCardProps = {
  approval: Approval;
  /** Receives the trimmed answer the reader chose or typed. */
  onRespond: (decision: ApprovalDecision) => void;
};

/**
 * Free-form or multiple-choice question the host is blocking on. The reader
 * either picks one offered option or types an answer; the picked option wins
 * over the draft, and a blank answer never leaves the card. Answers are always
 * trimmed before they reach the host.
 */
export function QuestionnaireCard({
  approval,
  onRespond,
}: QuestionnaireCardProps) {
  const { question, options } = readQuestionnaire(approval);
  const [selected, setSelected] = useState<number | null>(null);
  const [draft, setDraft] = useState("");

  const answer =
    selected !== null
      ? (options[selected]?.value ?? "")
      : draft.trim().length > 0
        ? draft.trim()
        : "";

  const submit = () => {
    if (!answer) {
      return;
    }
    onRespond({ outcome: "answered", modified_input: null, answer });
  };

  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Input requested</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.kind}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <p className="text-sm text-foreground">{question}</p>
        {options.length > 0 ? (
          <fieldset className="flex flex-wrap gap-1 border-0 p-0">
            <legend className="sr-only">Answer options</legend>
            {options.map((option, index) => (
              <Button
                key={`${option.id ?? option.label}:${index}`}
                size="sm"
                variant={selected === index ? "default" : "outline"}
                aria-pressed={selected === index}
                onClick={() => setSelected(index)}
              >
                {option.label}
              </Button>
            ))}
          </fieldset>
        ) : null}
        <div className="flex items-center gap-2">
          <input
            aria-label="Your answer"
            className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-invalid:border-danger aria-invalid:focus-visible:outline-danger disabled:cursor-not-allowed disabled:opacity-45"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                submit();
              }
            }}
          />
          <Button size="sm" disabled={!answer} onClick={submit}>
            Submit
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}
