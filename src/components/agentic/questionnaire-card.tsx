import { asRecord } from "@braid/client-runtime";
import type { Approval, ApprovalDecision } from "@braid/protocol-ts";
import { useId, useState } from "react";
import { type Translate, translate, useT } from "../../lib/i18n";
import { cn } from "../../lib/utils";
import { Badge } from "../ui/badge";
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
  /** Secondary explanation the provider supplied, when it carried one. */
  description: string | null;
  /** Whether this option is the suggested answer. */
  recommended: boolean;
};

/** One question read from an approval request. */
export type QuestionnaireField = {
  /** Stable identifier the payload carried, when it had one. */
  id: string | null;
  /** Short provider label above the question, when it carried one. */
  header: string | null;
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
  /** Whether a typed answer is offered as the last option row. */
  allowCustom: boolean;
};

/** Every question read from one approval request. */
export type QuestionnaireContent = {
  fields: QuestionnaireField[];
};

const DEFAULT_QUESTION = "The agent needs an answer before it can continue.";

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim().length > 0 ? value : null;
}

/**
 * Reads one option. A bare string is both its label and its submitted value; an
 * object may carry an id, a display label, the submitted value, an explanation
 * and a suggestion mark. The submitted value falls back to the id and then the
 * label so a partially shaped option still answers with something meaningful.
 */
function readOption(value: unknown): QuestionnaireOption | null {
  if (typeof value === "string") {
    return value.trim().length > 0
      ? {
          id: null,
          label: value,
          value,
          description: null,
          recommended: false,
        }
      : null;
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
    description: text(record.description) ?? text(record.detail),
    recommended:
      record.recommended === true ||
      record.isRecommended === true ||
      record.preferred === true ||
      record.default === true,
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
 * Marks the suggested answer of one field. A provider that carries an explicit
 * mark keeps it; otherwise the first offered option is the recommendation, so a
 * question with choices always names one.
 */
function markRecommended(
  options: QuestionnaireOption[],
): QuestionnaireOption[] {
  if (options.length === 0 || options.some((option) => option.recommended)) {
    return options;
  }
  return options.map((option, index) =>
    index === 0 ? { ...option, recommended: true } : option,
  );
}

/**
 * Reads one question. The provider decides how the payload is worded, so the
 * text falls back across the payload's question labels and the choices may be
 * named `options` or `choices`. A field without `required` counts as required
 * so a multi-field payload can never be answered partially. A question keeps the
 * typed-answer row unless the payload turns it off with `isOther: false`.
 */
function readField(
  value: unknown,
  index: number,
  t: Translate,
): QuestionnaireField | null {
  if (typeof value === "string") {
    return value.trim().length > 0
      ? {
          id: null,
          header: null,
          text: value,
          required: true,
          options: [],
          multiple: false,
          allowCustom: true,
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
  const options = markRecommended(
    offered.length > 0 ? offered : readOptions(record.choices),
  );
  if (!labelText && options.length === 0) {
    return null;
  }
  return {
    id,
    header: text(record.header),
    text: labelText ?? t("Question {number}", { number: index + 1 }),
    required: record.required !== false,
    options,
    multiple: record.multiSelect === true || record.type === "multiselect",
    // A question with no offered answers must keep its typed row, or it could
    // never be answered; `isOther: false` only removes it beside real options.
    allowCustom: record.isOther !== false || options.length === 0,
  };
}

/**
 * Reads every question from an approval request. Structured payloads carry the
 * ordered list under `questions` or `fields`; a single-question provider may
 * instead name one `question`/`prompt` with its `options`/`choices`, which is
 * read as one required field.
 */
export function readQuestionnaire(
  approval: Approval,
  t: Translate = (source, vars) => translate("en", source, vars),
): QuestionnaireContent {
  const payload = asRecord(approval.request.payload) ?? {};
  const listed = Array.isArray(payload.questions)
    ? payload.questions
    : Array.isArray(payload.fields)
      ? payload.fields
      : null;
  if (listed) {
    const fields = listed
      .map((entry, index) => readField(entry, index, t))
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
    t(DEFAULT_QUESTION);
  const offered = readOptions(payload.options);
  return {
    fields: [
      {
        id: null,
        header: null,
        text: question,
        required: true,
        options: markRecommended(
          offered.length > 0 ? offered : readOptions(payload.choices),
        ),
        multiple: payload.multiSelect === true,
        allowCustom: true,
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
 * Questions are answered one step at a time: only the current question is
 * shown, offered options are listed one per row under their ordinal, and the
 * reader advances or submits only after answering it. Every question ends with
 * a numbered custom-answer row, so a typed answer is one more option rather
 * than a separate field. Answers submit in field order, with the legacy single
 * `answer` and flat `answers` kept for a payload that only understands one
 * value per field, and a blank required answer never advances.
 */
export function QuestionnaireFields({
  approval,
  onRespond,
}: QuestionnaireFieldsProps) {
  const t = useT();
  const { fields } = readQuestionnaire(approval, t);
  const [step, setStep] = useState(0);
  const [custom, setCustom] = useState<string[]>(() => fields.map(() => ""));
  const [picked, setPicked] = useState<number[][]>(() => fields.map(() => []));
  const baseId = useId();

  /** Every value the reader chose or typed for one field, in option order. */
  const groupAt = (index: number): string[] => {
    const field = fields[index];
    if (!field) {
      return [];
    }
    const typed = (custom[index] ?? "").trim();
    if (typed.length > 0) {
      return [typed];
    }
    return (picked[index] ?? [])
      .slice()
      .sort((left, right) => left - right)
      .map((optionIndex) => field.options[optionIndex]?.value)
      .filter((value): value is string => Boolean(value?.trim()));
  };

  const active = Math.min(step, Math.max(fields.length - 1, 0));
  const field = fields[active];
  const last = active >= fields.length - 1;
  const answered = field
    ? !field.required || groupAt(active).length > 0
    : false;

  /** Picks one option and drops a typed answer so the pick is what submits. */
  const choose = (index: number, optionIndex: number) => {
    const target = fields[index];
    if (!target?.options[optionIndex]) {
      return;
    }
    setPicked((current) =>
      current.map((entry, position) => {
        if (position !== index) {
          return entry;
        }
        if (!target.multiple) {
          return [optionIndex];
        }
        return entry.includes(optionIndex)
          ? entry.filter((selectedIndex) => selectedIndex !== optionIndex)
          : [...entry, optionIndex];
      }),
    );
    setCustom((current) =>
      current.map((entry, position) => (position === index ? "" : entry)),
    );
  };

  /** Moves to the next question, or sends every answer from the last one. */
  const advance = () => {
    if (!answered) {
      return;
    }
    if (!last) {
      setStep(active + 1);
      return;
    }
    const groups = fields.map((_field, index) => groupAt(index));
    const answers = groups.map((group) => group[0] ?? "");
    const first = answers[0] ?? "";
    const multiple = fields.some((entry) => entry.multiple);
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

  if (!field) {
    return null;
  }

  const customChosen = (custom[active] ?? "").trim().length > 0;
  const customOrdinal = field.options.length + 1;

  return (
    <div data-questionnaire="" className="flex flex-col gap-2.5">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="flex min-w-0 flex-col gap-0.5">
          {field.header ? (
            <span className="text-2xs font-medium tracking-wide text-muted-foreground uppercase">
              {field.header}
            </span>
          ) : null}
          <span className="flex flex-wrap items-center gap-1.5">
            <span className="text-sm leading-snug text-foreground">
              {field.text}
            </span>
            <Badge tone={field.multiple ? "info" : "neutral"}>
              {field.multiple
                ? t("Multiple choice")
                : field.options.length > 0
                  ? t("Single choice")
                  : t("Free text")}
            </Badge>
          </span>
        </span>
        {fields.length > 1 ? (
          <span className="text-2xs font-medium whitespace-nowrap text-muted-foreground">
            {t("Question {current} of {total}", {
              current: active + 1,
              total: fields.length,
            })}
          </span>
        ) : null}
      </div>

      <ul className="flex flex-col gap-1">
        {field.options.map((option, optionIndex) => {
          const pressed = (picked[active] ?? []).includes(optionIndex);
          return (
            <li key={`${option.id ?? option.label}:${optionIndex}`}>
              <button
                type="button"
                aria-label={option.label}
                aria-describedby={
                  option.recommended || option.description
                    ? `${baseId}-detail-${optionIndex}`
                    : undefined
                }
                aria-pressed={pressed}
                className={cn(
                  "flex w-full items-start gap-2 rounded-md border px-2 py-1.5 text-left transition-colors",
                  "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                  pressed
                    ? "border-accent/60 bg-accent/10"
                    : "border-border bg-surface hover:border-border-strong hover:bg-surface-muted/70",
                )}
                onClick={() => choose(active, optionIndex)}
              >
                <span
                  aria-hidden="true"
                  className={cn(
                    "mt-0.5 flex size-5 shrink-0 items-center justify-center rounded border font-mono text-2xs",
                    pressed
                      ? "border-accent bg-accent text-accent-foreground"
                      : "border-border text-muted-foreground",
                  )}
                >
                  {optionIndex + 1}
                </span>
                <span className="flex min-w-0 flex-col gap-0.5">
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span className="text-sm text-foreground">
                      {option.label}
                    </span>
                    {option.recommended ? (
                      <Badge tone="info">{t("Recommended")}</Badge>
                    ) : null}
                  </span>
                  {option.description ? (
                    <span className="text-xs text-muted-foreground">
                      {option.description}
                    </span>
                  ) : null}
                  {option.recommended || option.description ? (
                    <span
                      id={`${baseId}-detail-${optionIndex}`}
                      className="sr-only"
                    >
                      {[
                        option.recommended ? t("Recommended.") : "",
                        option.description ?? "",
                      ].join(" ")}
                    </span>
                  ) : null}
                </span>
              </button>
            </li>
          );
        })}
        {field.allowCustom ? (
          <li>
            <label
              className={cn(
                "flex w-full items-center gap-2 rounded-md border px-2 py-1 transition-colors",
                "focus-within:border-accent focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-focus",
                customChosen
                  ? "border-accent/60 bg-accent/10"
                  : "border-border bg-surface",
              )}
            >
              {field.options.length > 0 ? (
                <span
                  aria-hidden="true"
                  className={cn(
                    "flex size-5 shrink-0 items-center justify-center rounded border font-mono text-2xs",
                    customChosen
                      ? "border-accent bg-accent text-accent-foreground"
                      : "border-border text-muted-foreground",
                  )}
                >
                  {customOrdinal}
                </span>
              ) : null}
              <input
                aria-label={field.text}
                placeholder={
                  field.options.length > 0
                    ? t("Custom answer")
                    : t("Type your answer")
                }
                className="h-7 w-full min-w-0 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground/60"
                value={custom[active] ?? ""}
                onChange={(event) => {
                  const next = event.target.value;
                  setCustom((current) =>
                    current.map((entry, position) =>
                      position === active ? next : entry,
                    ),
                  );
                  setPicked((current) =>
                    current.map((entry, position) =>
                      position === active ? [] : entry,
                    ),
                  );
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    advance();
                  }
                }}
              />
            </label>
          </li>
        ) : null}
      </ul>

      <div className="flex flex-wrap items-center gap-2">
        {active > 0 ? (
          <Button size="sm" variant="ghost" onClick={() => setStep(active - 1)}>
            {t("Back")}
          </Button>
        ) : null}
        <Button size="sm" disabled={!answered} onClick={advance}>
          {last ? t("Submit") : t("Next")}
        </Button>
        <span className="text-2xs text-muted-foreground">
          {field.multiple
            ? t("Several options may be selected")
            : field.options.length > 0
              ? t("Pick one or type your own")
              : t("An answer is required")}
        </span>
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
  const t = useT();
  return (
    <Card className="border-warning/60 bg-warning-surface">
      <CardHeader>
        <CardTitle>{t("Input requested")}</CardTitle>
        <span className="text-xs text-muted-foreground">{approval.kind}</span>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        <QuestionnaireFields approval={approval} onRespond={onRespond} />
      </CardContent>
    </Card>
  );
}
