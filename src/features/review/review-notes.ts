import { asRecord } from "@braid/client-runtime";

export type ReviewNoteStatus = "open" | "resolved";
export type ReviewNoteSide = "old" | "new";

export type ReviewNote = {
  note_id: string;
  project_id: string;
  workspace_id: string;
  path: string;
  side: ReviewNoteSide;
  start_line: number;
  end_line: number;
  snippet: string;
  body: string;
  status: ReviewNoteStatus;
  created_at: number;
  updated_at: number;
};

export type ReviewNoteDisplay = ReviewNote & {
  outdated: boolean;
};

function boundedString(value: unknown, max: number): string {
  return typeof value === "string" ? value.slice(0, max) : "";
}

function positiveLine(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value >= 1
    ? value
    : null;
}

/** Parses one untrusted note response; malformed rows are dropped instead of crashing. */
export function parseReviewNote(value: unknown): ReviewNote | null {
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const noteId = boundedString(record.note_id, 128);
  const path = boundedString(record.path, 4096);
  const start = positiveLine(record.start_line);
  const end = positiveLine(record.end_line) ?? start;
  if (!noteId || !path || start === null || end === null) {
    return null;
  }
  const body = boundedString(record.body ?? record.text, 16384).trim();
  if (!body) {
    return null;
  }
  const side = record.side === "old" ? "old" : "new";
  const status = record.status === "resolved" ? "resolved" : "open";
  return {
    note_id: noteId,
    project_id: boundedString(record.project_id, 128),
    workspace_id: boundedString(record.workspace_id, 128),
    path,
    side,
    start_line: Math.min(start, end),
    end_line: Math.max(start, end),
    snippet: boundedString(record.snippet, 8192),
    body,
    status,
    created_at: typeof record.created_at === "number" ? record.created_at : 0,
    updated_at: typeof record.updated_at === "number" ? record.updated_at : 0,
  };
}

export function parseReviewNotesResponse(value: unknown): ReviewNote[] {
  const record = asRecord(value);
  const list = Array.isArray(value)
    ? value
    : record && Array.isArray(record.notes)
      ? record.notes
      : record && Array.isArray(record.data)
        ? record.data
        : record &&
            asRecord(record.data) &&
            Array.isArray((record.data as Record<string, unknown>).notes)
          ? ((record.data as Record<string, unknown>).notes as unknown[])
          : [];
  const notes: ReviewNote[] = [];
  const seen = new Set<string>();
  for (const entry of list) {
    const note = parseReviewNote(entry);
    if (note && !seen.has(note.note_id)) {
      seen.add(note.note_id);
      notes.push(note);
    }
  }
  return notes;
}

export function normalizeSnippet(value: string): string {
  return value.replace(/\r\n/g, "\n").replace(/\n+$/, "");
}

/** Builds a line-anchored batch prompt from unresolved notes, grouped by file. */
export function buildReviewPrompt(
  notes: ReviewNoteDisplay[],
  options: { maxNotes?: number; maxBody?: number } = {},
): string {
  const maxNotes = options.maxNotes ?? 80;
  const maxBody = options.maxBody ?? 4000;
  const grouped = new Map<string, ReviewNoteDisplay[]>();
  for (const note of notes
    .filter((entry) => entry.status === "open")
    .slice(0, maxNotes)) {
    const list = grouped.get(note.path) ?? [];
    list.push(note);
    grouped.set(note.path, list);
  }
  const sections: string[] = [];
  for (const [path, entries] of [...grouped.entries()].sort(([left], [right]) =>
    left.localeCompare(right),
  )) {
    const rows = entries
      .sort(
        (left, right) =>
          left.start_line - right.start_line ||
          left.note_id.localeCompare(right.note_id),
      )
      .map((note, index) => {
        const range =
          note.start_line === note.end_line
            ? `L${note.start_line}`
            : `L${note.start_line}-L${note.end_line}`;
        const snippet = note.snippet.replace(/\s+/g, " ").trim().slice(0, 140);
        const body = note.body.slice(0, maxBody);
        const stale = note.outdated
          ? "\n   (anchor may be outdated - locate by snippet)"
          : "";
        return `${index + 1}. ${range} (${snippet || "no snippet"})\n   Note: ${body}${stale}`;
      })
      .join("\n");
    sections.push(`File: ${path}\n${rows}`);
  }
  if (sections.length === 0) {
    return "";
  }
  return [
    "Please address the following diff review notes. Work through each note, make the requested changes, and summarize what was changed and verified.",
    "",
    ...sections,
    "",
    "Requirements: do not bypass checks or tests; if a note is outdated, locate the intended code by its snippet before editing.",
  ].join("\n");
}
