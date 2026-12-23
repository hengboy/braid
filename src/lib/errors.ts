import { asRecord } from "@braid/client-runtime";
import type { Translate } from "./i18n";

/**
 * The one human-readable text for a rejected command, `Error` or failure
 * payload.
 *
 * A host rejection reaches the workbench as an `Error`, as a bare `{ message }`
 * payload or as some other value. Surfaces that must show fixed copy pass a
 * `fallback` instead of restating the same precedence chain.
 */
export function describeError(error: unknown, fallback?: string): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  const message = asRecord(error)?.message;
  if (typeof message === "string" && message.length > 0) {
    return message;
  }
  return fallback ?? String(error);
}

/**
 * The human-readable failure for a surface that shows fixed copy.
 *
 * `describeError` also reads a `{ message }` payload; this variant keeps the
 * original ordering for surfaces whose rejection is an `Error`, a bare string
 * or something else that must fall back to the caller's wording.
 */
export function failureOr(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  return typeof error === "string" && error.length > 0 ? error : fallback;
}

/** Whether a command result reports rejection or failure. */
export function isRejectedCommandResult(value: unknown): boolean {
  const record = asRecord(value);
  return (
    record?.ok === false ||
    record?.status === "rejected" ||
    record?.status === "failed"
  );
}

/**
 * The structured failure a command result carries, if any.
 *
 * A result is a failure when it reports `ok: false` or `status: "failed"`, or
 * when it carries a nested `error` object with a `message` or `code`.
 */
export function failureOf(value: unknown, t?: Translate): string | null {
  const record = asRecord(value);
  if (!record) {
    return null;
  }
  const nested = asRecord(record.error);
  const message = typeof nested?.message === "string" ? nested.message : null;
  const code = typeof nested?.code === "string" ? nested.code : null;
  const rejected = record.ok === false || record.status === "failed";
  if (!message && !code && !rejected) {
    return null;
  }
  const fallback = "The host rejected the command.";
  return message ?? code ?? (t ? t(fallback) : fallback);
}
