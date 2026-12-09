import { asRecord } from "./record";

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
 * The structured failure a command result carries, if any.
 *
 * A result is a failure when it reports `ok: false` or `status: "failed"`, or
 * when it carries a nested `error` object with a `message` or `code`.
 */
export function failureOf(value: unknown): string | null {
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
  return message ?? code ?? "The host rejected the command.";
}
