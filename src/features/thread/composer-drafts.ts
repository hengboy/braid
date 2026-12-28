import type {
  AgentExtensionEntry,
  AttachmentInfo,
  PermissionMode,
} from "@braid/protocol-ts";
import { useSyncExternalStore } from "react";
import type {
  ComposerAnnotation,
  ComposerAnnotationRect,
  ComposerContext,
} from "@/lib/composer-annotations";
import { browserStorage } from "@/lib/storage";
import type { ComposerMention } from "./agentExtensions";

/**
 * Browser-local unsent composer state per conversation. It is recovery and
 * display state only: the host never sees a draft, nothing crosses clients, and
 * a missing or malformed entry simply starts the composer empty.
 *
 * `braid.composer-drafts` maps thread ids to entries. Older versions stored a
 * bare draft string; those entries still parse as `{ text }`. New writes store
 * one validated object carrying the message, attachments, picked agent
 * extensions and posture (provider, model, effort, permission mode). No host
 * credential is ever written here.
 */
const STORAGE_KEY = "braid.composer-drafts";

const MAX_TEXT_LENGTH = 200_000;
const MAX_ATTACHMENTS = 32;
const MAX_EXTENSIONS = 64;
const MAX_SHORT_STRING = 256;
const MAX_MODEL_STRING = 512;
const MAX_ANNOTATIONS = 20;
const MAX_CONTEXTS = 20;
const MAX_ANNOTATION_COMPONENTS = 6;
const MAX_URL_STRING = 2048;
const MAX_TITLE_STRING = 512;
const MAX_TAG_STRING = 64;
const MAX_SELECTOR_STRING = 1024;
const MAX_TEXT_SNIPPET_STRING = 2000;
const MAX_COMMENT_STRING = 2000;
const MAX_SOURCE_STRING = 512;
const MAX_COMPONENT_STRING = 256;
const MAX_FORMATTED_STRING = 2000;
const MAX_THUMBNAIL_STRING = 500_000;

const PERMISSION_MODES: ReadonlySet<PermissionMode> = new Set([
  "supervised",
  "auto_accept_edits",
  "auto",
  "full_access",
]);
const EXTENSION_KINDS: ReadonlySet<AgentExtensionEntry["kind"]> = new Set([
  "skill",
  "command",
  "unknown",
]);
const EXTENSION_SOURCES: ReadonlySet<AgentExtensionEntry["source"]> = new Set([
  "user",
  "project",
  "unknown",
]);

/** Validated persisted composer state for one conversation. */
export type StoredThreadDraft = {
  text: string;
  attachments?: AttachmentInfo[];
  selectedExtensions?: AgentExtensionEntry[];
  selectedMentions?: ComposerMention[];
  annotations?: ComposerAnnotation[];
  contexts?: ComposerContext[];
  providerId?: string;
  modelId?: string;
  reasoningEffort?: string | null;
  permissionMode?: PermissionMode;
};

/** Shape captured by the composer for one conversation. */
export type ThreadComposerInput = {
  text: string;
  attachments: AttachmentInfo[];
  selectedExtensions: AgentExtensionEntry[];
  selectedMentions?: ComposerMention[];
  annotations?: ComposerAnnotation[];
  contexts?: ComposerContext[];
  providerId: string;
  modelId: string;
  reasoningEffort: string | null;
  permissionMode: PermissionMode;
};

type DraftMap = Record<string, StoredThreadDraft>;

const listeners = new Set<() => void>();

/** Last snapshot handed to React, kept so a text edit never changes identity. */
let cachedSnapshot: { raw: string | null; ids: ReadonlySet<string> } | null =
  null;

function readRaw(): string | null {
  const store = browserStorage();
  if (!store) {
    return null;
  }
  try {
    return store.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

function boundedString(value: unknown, max: number): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }
  return value.length > max ? value.slice(0, max) : value;
}

function nonEmptyString(value: unknown, max: number): string | undefined {
  const text = boundedString(value, max);
  return text !== undefined && text !== "" ? text : undefined;
}

function record(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  return value as Record<string, unknown>;
}

/**
 * Keeps the fields an attachment chip and message send need. Stale or partial
 * metadata degrades to safe placeholder fields instead of breaking the draft.
 */
function parseAttachment(value: unknown): AttachmentInfo | null {
  const raw = record(value);
  if (!raw) {
    return null;
  }
  const id = nonEmptyString(raw.attachment_id, MAX_SHORT_STRING);
  if (!id) {
    return null;
  }
  const name = nonEmptyString(raw.name, MAX_SHORT_STRING) ?? id;
  return {
    attachment_id: id,
    thread_id: boundedString(raw.thread_id, MAX_SHORT_STRING) ?? "",
    name,
    mime_type:
      nonEmptyString(raw.mime_type, MAX_SHORT_STRING) ??
      "application/octet-stream",
    size_bytes:
      typeof raw.size_bytes === "number" &&
      Number.isFinite(raw.size_bytes) &&
      raw.size_bytes >= 0
        ? raw.size_bytes
        : 0,
    sha256: boundedString(raw.sha256, MAX_SHORT_STRING) ?? "",
    created_at:
      typeof raw.created_at === "number" && Number.isFinite(raw.created_at)
        ? raw.created_at
        : 0,
  };
}

function parseAttachments(value: unknown): AttachmentInfo[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const attachments: AttachmentInfo[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    if (attachments.length >= MAX_ATTACHMENTS) {
      break;
    }
    const attachment = parseAttachment(item);
    if (!attachment || seen.has(attachment.attachment_id)) {
      continue;
    }
    seen.add(attachment.attachment_id);
    attachments.push(attachment);
  }
  return attachments;
}

function parseExtension(value: unknown): AgentExtensionEntry | null {
  const raw = record(value);
  if (!raw) {
    return null;
  }
  const name = nonEmptyString(raw.name, MAX_SHORT_STRING);
  const invocation = nonEmptyString(raw.invocation, MAX_SHORT_STRING);
  if (!name || !invocation) {
    return null;
  }
  return {
    kind: EXTENSION_KINDS.has(raw.kind as AgentExtensionEntry["kind"])
      ? (raw.kind as AgentExtensionEntry["kind"])
      : "unknown",
    name,
    description: boundedString(raw.description, MAX_MODEL_STRING) ?? "",
    source: EXTENSION_SOURCES.has(raw.source as AgentExtensionEntry["source"])
      ? (raw.source as AgentExtensionEntry["source"])
      : "unknown",
    invocation,
  };
}

function parseExtensions(value: unknown): AgentExtensionEntry[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const extensions: AgentExtensionEntry[] = [];
  for (const item of value) {
    if (extensions.length >= MAX_EXTENSIONS) {
      break;
    }
    const extension = parseExtension(item);
    if (extension) {
      extensions.push(extension);
    }
  }
  return extensions;
}

const MENTION_KINDS: ReadonlySet<ComposerMention["kind"]> = new Set([
  "agent",
  "playbook",
  "worker",
]);

function parseMentions(value: unknown): ComposerMention[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const mentions: ComposerMention[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    const raw = record(item);
    if (!raw) {
      continue;
    }
    // Legacy role-kind draft mentions are discarded without breaking the draft.
    if (
      raw.kind === "role" ||
      !MENTION_KINDS.has(raw.kind as ComposerMention["kind"])
    ) {
      continue;
    }
    const kind = raw.kind as ComposerMention["kind"];
    const name = nonEmptyString(raw.name, MAX_SHORT_STRING);
    const token = nonEmptyString(raw.token, MAX_MODEL_STRING);
    if (!name || !token) {
      continue;
    }
    const key = `${kind}:${token}`;
    if (seen.has(key) || mentions.length >= MAX_EXTENSIONS) {
      continue;
    }
    seen.add(key);
    const provider = nonEmptyString(raw.provider, MAX_SHORT_STRING);
    const label = nonEmptyString(raw.label, MAX_MODEL_STRING);
    mentions.push({
      kind,
      name,
      token,
      ...(label ? { label } : {}),
      ...(provider ? { provider } : {}),
    });
  }
  return mentions;
}

function parseRect(value: unknown): ComposerAnnotationRect {
  const raw = record(value);
  const finite = (item: unknown): number =>
    typeof item === "number" && Number.isFinite(item) ? item : 0;
  return {
    x: finite(raw?.x),
    y: finite(raw?.y),
    width: finite(raw?.width),
    height: finite(raw?.height),
  };
}

function parseComponents(value: unknown): string[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const components: string[] = [];
  for (const item of value) {
    if (components.length >= MAX_ANNOTATION_COMPONENTS) {
      break;
    }
    const component = nonEmptyString(item, MAX_COMPONENT_STRING);
    if (component) {
      components.push(component);
    }
  }
  return components;
}

function parseThumbnailDataUrl(value: unknown): string | null {
  return nonEmptyString(value, MAX_THUMBNAIL_STRING) ?? null;
}

function parseAnnotation(value: unknown): ComposerAnnotation | null {
  const raw = record(value);
  if (!raw) {
    return null;
  }
  const id = nonEmptyString(raw.id, MAX_SHORT_STRING);
  if (!id) {
    return null;
  }
  return {
    id,
    url: boundedString(raw.url, MAX_URL_STRING) ?? "",
    title: boundedString(raw.title, MAX_TITLE_STRING) ?? "",
    tagName: boundedString(raw.tagName, MAX_TAG_STRING) ?? "",
    selector: boundedString(raw.selector, MAX_SELECTOR_STRING) ?? "",
    sourceFile: nonEmptyString(raw.sourceFile, MAX_SOURCE_STRING) ?? null,
    reactComponents: parseComponents(raw.reactComponents),
    textSnippet: boundedString(raw.textSnippet, MAX_TEXT_SNIPPET_STRING) ?? "",
    comment: boundedString(raw.comment, MAX_COMMENT_STRING) ?? "",
    rect: parseRect(raw.rect),
    thumbnailDataUrl: parseThumbnailDataUrl(raw.thumbnailDataUrl),
    attachment: parseAttachment(raw.attachment),
  };
}

function parseAnnotations(value: unknown): ComposerAnnotation[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const annotations: ComposerAnnotation[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    if (annotations.length >= MAX_ANNOTATIONS) {
      break;
    }
    const annotation = parseAnnotation(item);
    if (!annotation || seen.has(annotation.id)) {
      continue;
    }
    seen.add(annotation.id);
    annotations.push(annotation);
  }
  return annotations;
}

function parseContext(value: unknown): ComposerContext | null {
  const raw = record(value);
  if (!raw) {
    return null;
  }
  const id = nonEmptyString(raw.id, MAX_SHORT_STRING);
  if (!id) {
    return null;
  }
  return {
    id,
    url: boundedString(raw.url, MAX_URL_STRING) ?? "",
    title: boundedString(raw.title, MAX_TITLE_STRING) ?? "",
    formatted: boundedString(raw.formatted, MAX_FORMATTED_STRING) ?? "",
    thumbnailDataUrl: parseThumbnailDataUrl(raw.thumbnailDataUrl),
    attachment: parseAttachment(raw.attachment),
  };
}

function parseContexts(value: unknown): ComposerContext[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const contexts: ComposerContext[] = [];
  const seen = new Set<string>();
  for (const item of value) {
    if (contexts.length >= MAX_CONTEXTS) {
      break;
    }
    const context = parseContext(item);
    if (!context || seen.has(context.id)) {
      continue;
    }
    seen.add(context.id);
    contexts.push(context);
  }
  return contexts;
}

function parsePermissionMode(value: unknown): PermissionMode | undefined {
  return typeof value === "string" &&
    PERMISSION_MODES.has(value as PermissionMode)
    ? (value as PermissionMode)
    : undefined;
}

/** Whether a stored draft carries anything the operator would notice losing. */
function hasDraftContent(draft: StoredThreadDraft): boolean {
  return (
    draft.text.trim() !== "" ||
    (draft.attachments?.length ?? 0) > 0 ||
    (draft.selectedExtensions?.length ?? 0) > 0 ||
    (draft.selectedMentions?.length ?? 0) > 0 ||
    (draft.annotations?.length ?? 0) > 0 ||
    (draft.contexts?.length ?? 0) > 0
  );
}

/** Parses one stored entry: legacy string text or validated object state. */
function parseEntry(value: unknown): StoredThreadDraft | null {
  if (typeof value === "string") {
    const text = boundedString(value, MAX_TEXT_LENGTH) ?? "";
    return { text };
  }
  const raw = record(value);
  if (!raw) {
    return null;
  }
  const draft: StoredThreadDraft = {
    text: boundedString(raw.text, MAX_TEXT_LENGTH) ?? "",
  };
  const attachments = parseAttachments(raw.attachments);
  if (attachments) {
    draft.attachments = attachments;
  }
  const selectedExtensions = parseExtensions(raw.selectedExtensions);
  if (selectedExtensions) {
    draft.selectedExtensions = selectedExtensions;
  }
  const selectedMentions = parseMentions(raw.selectedMentions);
  if (selectedMentions) {
    draft.selectedMentions = selectedMentions;
  }
  const annotations = parseAnnotations(raw.annotations);
  if (annotations) {
    draft.annotations = annotations;
  }
  const contexts = parseContexts(raw.contexts);
  if (contexts) {
    draft.contexts = contexts;
  }
  const providerId = nonEmptyString(raw.providerId, MAX_SHORT_STRING);
  if (providerId !== undefined) {
    draft.providerId = providerId;
  }
  const modelId = nonEmptyString(raw.modelId, MAX_MODEL_STRING);
  if (modelId !== undefined) {
    draft.modelId = modelId;
  }
  if (raw.reasoningEffort === null) {
    draft.reasoningEffort = null;
  } else {
    const effort = boundedString(raw.reasoningEffort, MAX_SHORT_STRING);
    if (effort !== undefined) {
      draft.reasoningEffort = effort;
    }
  }
  const permissionMode = parsePermissionMode(raw.permissionMode);
  if (permissionMode !== undefined) {
    draft.permissionMode = permissionMode;
  }
  if (!hasDraftContent(draft)) {
    return null;
  }
  return draft;
}

/** Validates and bounds a composer input for persistence. */
function normalizeInput(input: ThreadComposerInput): StoredThreadDraft {
  const draft: StoredThreadDraft = {
    text: boundedString(input.text, MAX_TEXT_LENGTH) ?? "",
    attachments: parseAttachments(input.attachments) ?? [],
    selectedExtensions: parseExtensions(input.selectedExtensions) ?? [],
  };
  if (input.selectedMentions !== undefined) {
    draft.selectedMentions = parseMentions(input.selectedMentions) ?? [];
  }
  if (input.annotations !== undefined) {
    draft.annotations = parseAnnotations(input.annotations) ?? [];
  }
  if (input.contexts !== undefined) {
    draft.contexts = parseContexts(input.contexts) ?? [];
  }
  const providerId = nonEmptyString(input.providerId, MAX_SHORT_STRING);
  if (providerId !== undefined) {
    draft.providerId = providerId;
  }
  const modelId = nonEmptyString(input.modelId, MAX_MODEL_STRING);
  if (modelId !== undefined) {
    draft.modelId = modelId;
  }
  if (input.reasoningEffort === null) {
    draft.reasoningEffort = null;
  } else {
    const effort = boundedString(input.reasoningEffort, MAX_SHORT_STRING);
    if (effort !== undefined) {
      draft.reasoningEffort = effort;
    }
  }
  const permissionMode = parsePermissionMode(input.permissionMode);
  if (permissionMode !== undefined) {
    draft.permissionMode = permissionMode;
  }
  return draft;
}

/** Keeps valid entries only, discarding malformed stored values. */
function parseDrafts(raw: string | null): DraftMap {
  if (!raw) {
    return {};
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  const entries = record(parsed);
  if (!entries) {
    return {};
  }
  const drafts: DraftMap = {};
  for (const [threadId, value] of Object.entries(entries)) {
    const draft = parseEntry(value);
    if (draft) {
      drafts[threadId] = draft;
    }
  }
  return drafts;
}

function readDrafts(): DraftMap {
  return parseDrafts(readRaw());
}

function writeDrafts(drafts: DraftMap): void {
  const store = browserStorage();
  if (!store) {
    return;
  }
  try {
    if (Object.keys(drafts).length === 0) {
      store.removeItem(STORAGE_KEY);
    } else {
      store.setItem(STORAGE_KEY, JSON.stringify(drafts));
    }
  } catch {
    // A full or blocked storage simply drops the draft.
  }
}

function draftIds(drafts: DraftMap): ReadonlySet<string> {
  const ids = new Set<string>();
  for (const [threadId, draft] of Object.entries(drafts)) {
    if (hasDraftContent(draft)) {
      ids.add(threadId);
    }
  }
  return ids;
}

function sameIds(
  left: ReadonlySet<string>,
  right: ReadonlySet<string>,
): boolean {
  if (left.size !== right.size) {
    return false;
  }
  for (const id of left) {
    if (!right.has(id)) {
      return false;
    }
  }
  return true;
}

function notify(): void {
  for (const listener of listeners) {
    listener();
  }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): ReadonlySet<string> {
  const raw = readRaw();
  if (cachedSnapshot && cachedSnapshot.raw === raw) {
    return cachedSnapshot.ids;
  }
  const ids = draftIds(parseDrafts(raw));
  // Edits rewrite the same ids; keep the previous snapshot in that case so
  // subscribers re-render only when a thread gains or loses a draft.
  const stable =
    cachedSnapshot && sameIds(cachedSnapshot.ids, ids)
      ? cachedSnapshot.ids
      : ids;
  cachedSnapshot = { raw, ids: stable };
  return stable;
}

/** Reads the unsent text stored for one conversation. */
export function readThreadDraft(threadId: string): string {
  return readDrafts()[threadId]?.text ?? "";
}

/**
 * Reads the full stored composer state for one conversation. Legacy string
 * entries restore as text only; absent or empty entries return `undefined`.
 */
export function readThreadInput(
  threadId: string,
): StoredThreadDraft | undefined {
  return readDrafts()[threadId];
}

/**
 * Stores the full composer state for one conversation. A draft with no message,
 * attachment or picked extension removes the entry instead.
 */
export function writeThreadInput(
  threadId: string,
  input: ThreadComposerInput,
): void {
  const drafts = readDrafts();
  const before = drafts[threadId];
  const hadDraft = before !== undefined && hasDraftContent(before);
  const next = normalizeInput(input);
  if (!hasDraftContent(next)) {
    if (before === undefined) {
      return;
    }
    delete drafts[threadId];
    writeDrafts(drafts);
    if (hadDraft) {
      notify();
    }
    return;
  }
  drafts[threadId] = next;
  writeDrafts(drafts);
  if (!hadDraft) {
    notify();
  }
}

/**
 * Stores raw draft text. A blank draft removes the entry, and subscribers hear
 * about a write only when the conversation gains or loses its draft.
 */
export function writeThreadDraft(threadId: string, text: string): void {
  const drafts = readDrafts();
  const before = drafts[threadId];
  const hadDraft = before !== undefined && hasDraftContent(before);
  if (text.trim() === "") {
    if (before === undefined) {
      return;
    }
    delete drafts[threadId];
    writeDrafts(drafts);
    if (hadDraft) {
      notify();
    }
    return;
  }
  drafts[threadId] = { text: boundedString(text, MAX_TEXT_LENGTH) ?? "" };
  writeDrafts(drafts);
  if (!hadDraft) {
    notify();
  }
}

/** Removes one conversation's stored draft. */
export function clearThreadDraft(threadId: string): void {
  const drafts = readDrafts();
  const before = drafts[threadId];
  if (before === undefined) {
    return;
  }
  delete drafts[threadId];
  writeDrafts(drafts);
  if (hasDraftContent(before)) {
    notify();
  }
}

/** Thread ids whose stored draft is non-empty, stable until that set changes. */
export function useThreadDraftIds(): ReadonlySet<string> {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}
