import { asRecord } from "@braid/client-runtime";
import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { useState } from "react";
import { Button } from "../ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../ui/card";

/** One answer a question field offers. */
export type QuestionnaireOption = {
  /** Stable identifier the payload carried, when it had one. */
  id: string | null;
  /** Text the reader sees and picks. */
  label: string;
  /** Text submitted for this option. */
  value: string;
};

/** One question read from an approval request. */
export type QuestionnaireField = {
  /** Stable identifier the payload carried, when it had one. */
  id: string | null;
  /** Question text the reader answers. */
  text: string;
  /** Whether a blank answer blocks submission; absent payloads default true. */
  required: boolean;
  /** Offered choices, empty for a free-text field. */
  options: QuestionnaireOption[];
  /**
   * Whether several options may be selected at once. OpenCode forms mark a field with
   * `type: "multiselect"`, while Claude's questions carry `multiSelect: true`.
   */
  multiple: boolean;
};

/** Every question and answers read from one approval request. */
export type QuestionnaireContent = {
  fields: QuestionnaireField[];
};

const DEFAULT_QUESTION = "The agent needs an answer before it can continue.";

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
 * Reads one question. The provider decides how the payload is worded, so the
 * text falls back across the payload's question labels and the choices may be
 * named `options` or `choices`. A field without `required` counts as required
 * so a multi-field payload can never be answered partially.
 */
function readField(value: unknown, index: number): QuestionnaireField | null {
  if (typeof value === "string") {
    return value.trim().length > 0
      ? {
          id: null,
          text: value,
          required: true,
          options: [],
          multiple: false,
        }
      : null;
  }
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const id = text(record.id) ?? text(record.key);
  const labelText =
    text(record.text) ??
    text(record.label) ??
    text(record.title) ??
    text(record.question);
  const offered = readOptions(record.options);
  const options = offered.length > 0 ? offered : readOptions(record.choices);
  if (!labelText && options.length === 0) {
    return null;
  }
  return {
    id,
    text: labelText ?? `Question ${index + 1}`,
    required: record.required !== false,
    options,
    multiple: record.multiSelect === true || record.type === "multiselect",
  };
}

/**
 * Reads every question from an approval request. Structured payloads carry the
 * ordered list under `questions` or `fields`; a single-question provider may
 * instead name one `question`/`prompt` with its `options`/`choices`, which is
 * read as one required field.
 */
export function readQuestionnaire(approval: Approval): QuestionnaireContent {
  const payload = asRecord(approval.request.payload) ?? {};
  const listed = Array.isArray(payload.questions)
    ? payload.questions
    : Array.isArray(payload.fields)
      ? payload.fields
      : null;
  if (listed) {
    const fields = listed
      .map((entry, index) => readField(entry, index))
      .filter((field): field is QuestionnaireField => field !== null);
    if (fields.length > 0) {
      return { fields };
    }
  }
  const question =
    text(payload.question) ??
    text(payload.prompt) ??
    text(payload.message) ??
    text(approval.request.command) ??
    text(approval.request.tool_name) ??
    DEFAULT_QUESTION;
  const offered = readOptions(payload.options);
  return {
    fields: [
      {
        id: null,
        text: question,
        required: true,
        options: offered.length > 0 ? offered : readOptions(payload.choices),
        multiple: payload.multiSelect === true,
      },
    ],
  };
}

export type QuestionnaireFieldsProps = {
  approval: Approval;
  /** Receives the ordered answers once every required field is filled. */
  onRespond: (decision: ApprovalDecision) => void;
};

/**
 * Ordered question fields shared by the sticky panel and the approval inbox.
 * The reader either picks offered options or types an answer; a picked option
 * fills that field, typing replaces it, and a blank or whitespace-only required
 * answer never leaves the form. A field marked multi-select keeps every toggled
 * option, while every other field keeps exactly one. Answers submit in field
 * order, with the legacy single `answer` and flat `answers` kept for a payload
 * that only understands one value per field.
 */
export function QuestionnaireFields({
  approval,
  onRespond,
}: QuestionnaireFieldsProps) {
  const { fields } = readQuestionnaire(approval);
  const [drafts, setDrafts] = useState<string[]>(() => fields.map(() => ""));
  const [selected, setSelected] = useState<number[][]>(() =>
    fields.map(() => []),
  );

  /** Every value the reader chose or typed for one field, in option order. */
  const groupAt = (index: number): string[] => {
    const field = fields[index];
    if (!field) {
      return [];
    }
    const typed = (drafts[index] ?? "").trim();
    if (typed.length > 0) {
      return [typed];
    }
    return selected[index]
      .slice()
      .sort((left, right) => left - right)
      .map((optionIndex) => field.options[optionIndex]?.value)
      .filter((value): value is string => Boolean(value && value.trim()));
  };
  const canSubmit = fields.every(
    (field, index) => !field.required || groupAt(index).length > 0,
  );
  const answered = fields.reduce(
    (count, _field, index) => count + (groupAt(index).length > 0 ? 1 : 0),
    0,
  );

  const choose = (index: number, optionIndex: number, value: string) => {
    const multiple = fields[index]?.multiple === true;
    setSelected((current) =>
      current.map((entry, position) => {
        if (position !== index) {
          return entry;
        }
        if (!multiple) {
          return [optionIndex];
        }
        return entry.includes(optionIndex)
          ? entry.filter((selectedIndex) => selectedIndex !== optionIndex)
          : [...entry, optionIndex];
      }),
    );
    setDrafts((current) =>
      current.map((entry, position) =>
        position === index ? (multiple ? "" : value) : entry,
      ),
    );
  };

  const submit = () => {
    if (!canSubmit) {
      return;
    }
    const groups = fields.map((_field, index) => groupAt(index));
    const answers = groups.map((group) => group[0] ?? "");
    const first = answers[0] ?? "";
    const multiple = fields.some((field) => field.multiple);
    onRespond({
      outcome: "answered",
      modified_input: null,
      answer: first.length > 0 ? first : null,
      // A structured payload keeps every field answer aligned with its field;
      // a single question relies on the legacy `answer` alone.
      ...(fields.length > 1 || multiple ? { answers } : {}),
      // Only a multi-select payload carries the grouped selection, so a
      // single-choice answer keeps the historical wire shape.
      ...(multiple ? { answers_grouped: groups } : {}),
    });
  };

  return (
    <div className="flex flex-col gap-2">
      <p className="text-xs text-muted-foreground">
        <span>
          {answered} of {fields.length}
        </span>{" "}
        answered
      </p>
      {fields.map((field, index) => (
        <fieldset
          key={field.id ?? index}
          className="flex flex-col gap-1 border-0 p-0"
        >
          <legend className="text-sm text-foreground">{field.text}</legend>
          {field.options.length > 0 ? (
            <div className="flex flex-wrap gap-1">
              {field.options.map((option, optionIndex) => {
                const pressed = (selected[index] ?? []).includes(optionIndex);
                return (
                  <Button
                    // A repeated label still answers differently by position.
                    key={`${option.id ?? option.label}:${optionIndex}`}
                    size="sm"
                    variant={pressed ? "default" : "outline"}
                    aria-pressed={pressed}
                    onClick={() => choose(index, optionIndex, option.value)}
                    onKeyDown={(event) => {
                      // Keyboard selection works even where the host does not
                      // translate Space or Enter on a focused button to a click.
                      if (event.key === " " || event.key === "Enter") {
                        event.preventDefault();
                        choose(index, optionIndex, option.value);
                      }
                    }}
                  >
                    {option.label}
                  </Button>
                );
              })}
            </div>
          ) : null}
          <input
            aria-label={field.text}
            className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-invalid:border-danger aria-invalid:focus-visible:outline-danger disabled:cursor-not-allowed disabled:opacity-45"
            value={drafts[index] ?? ""}
            onChange={(event) => {
              const next = event.target.value;
              setDrafts((current) =>
                current.map((entry, position) =>
                  position === index ? next : entry,
                ),
              );
              setSelected((current) =>
                current.map((entry, position) =>
                  position === index ? [] : entry,
                ),
              );
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                submit();
              }
            }}
          />
        </fieldset>
      ))}
      <div className="flex items-center gap-2">
        <Button size="sm" disabled={!canSubmit} onClick={submit}>
          Submit
        </Button>
      </div>
    </div>
  );
}

export type QuestionnaireCardProps = {
  approval: Approval;
  /** Receives the ordered answers once every required field is filled. */
  onRespond: (decision: ApprovalDecision) => void;
};

/**
 * Question card for the approval inbox. Answers are trimmed before they reach
 * the host and a blank required answer never leaves the card.
 */
export function QuestionnaireCard({
  approval,
  onRespond,
}: QuestionnaireCardProps) {
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>Input requested</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.kind}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <QuestionnaireFields approval={approval} onRespond={onRespond} />
      </CardContent>
    </Card>
  );
}
