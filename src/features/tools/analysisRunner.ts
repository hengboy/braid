import { isRecord } from "@braid/client-runtime";
import type { PrereviewResult, ResearchResult } from "@braid/protocol-ts";

export type { PrereviewResult, ResearchResult } from "@braid/protocol-ts";

export {
  type AnalysisRunnerResolution,
  type AnalysisRunnerWire,
  resolveAnalysisRunner,
  UNAVAILABLE_ANALYSIS_RUNNER,
} from "../thread";

export type PrereviewRecord = {
  projectId: string;
  number: number;
  result: PrereviewResult;
  providerId: string;
  createdAt: number;
};

export type ResearchRecord = {
  projectId: string;
  number: number;
  result: ResearchResult;
  providerId: string;
  createdAt: number;
};

function asText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function asStringList(value: unknown): string[] {
  if (typeof value === "string") {
    const text = value.trim();
    return text ? [text] : [];
  }
  if (!Array.isArray(value)) {
    return [];
  }
  const items: string[] = [];
  for (const entry of value) {
    if (typeof entry === "string") {
      const text = entry.trim();
      if (text) {
        items.push(text);
      }
      continue;
    }
    if (!isRecord(entry)) {
      continue;
    }
    const candidate =
      entry.path ?? entry.file ?? entry.name ?? entry.title ?? entry.text;
    if (typeof candidate === "string" && candidate.trim()) {
      items.push(candidate.trim());
    }
  }
  return items;
}

function asFeasible(value: unknown): string {
  if (typeof value === "string") {
    return value.trim();
  }
  if (value === true) {
    return "likely";
  }
  if (value === false) {
    return "unlikely";
  }
  return "";
}

function asResultRecord(value: unknown): Record<string, unknown> | null {
  const record = isRecord(value) ? value : null;
  if (!record) {
    return null;
  }
  const nested = isRecord(record.result) ? record.result : record;
  return nested;
}

function responseMeta(
  raw: unknown,
  fallbackProvider: string,
): { providerId: string; createdAt: number } {
  const record = isRecord(raw) ? raw : {};
  const providerId =
    typeof record.provider_id === "string" && record.provider_id.length > 0
      ? record.provider_id
      : fallbackProvider;
  const createdAt =
    typeof record.created_at === "number" && Number.isFinite(record.created_at)
      ? record.created_at
      : Date.now();
  return { providerId, createdAt };
}

/** Normalizes a pre-review response into the local record shape. */
export function parsePrereviewResponse(
  raw: unknown,
  fallbackProvider: string,
): PrereviewRecord | null {
  const result = asResultRecord(raw);
  if (!result) {
    return null;
  }
  const meta = responseMeta(raw, fallbackProvider);
  return {
    projectId: "",
    number: 0,
    result: {
      risk: asText(result.risk) || "unknown",
      summary: asText(result.summary),
      files: asStringList(result.files),
      ci_note: asText(result.ci_note),
      focus: asStringList(result.focus),
    },
    providerId: meta.providerId,
    createdAt: meta.createdAt,
  };
}

/** Normalizes a research response into the local record shape. */
export function parseResearchResponse(
  raw: unknown,
  fallbackProvider: string,
): ResearchRecord | null {
  const result = asResultRecord(raw);
  if (!result) {
    return null;
  }
  const meta = responseMeta(raw, fallbackProvider);
  return {
    projectId: "",
    number: 0,
    result: {
      feasible: asFeasible(result.feasible),
      summary: asText(result.summary),
      files: asStringList(result.files),
      plan: asStringList(result.plan),
      risks: asStringList(result.risks),
      split: asStringList(result.split),
      estimate: asText(result.estimate),
    },
    providerId: meta.providerId,
    createdAt: meta.createdAt,
  };
}

/** Reads the merge acknowledgement; only an explicit `merged: true` counts. */
export function parseMergeResponse(raw: unknown): boolean {
  return isRecord(raw) && raw.merged === true;
}
