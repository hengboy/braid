import type { ErrorBody, ErrorCode } from "@braid/protocol-ts";
import { isRecord } from "./record";

/** Serializes supplied query parameters, omitting undefined values. */
export function queryString(
  params: Record<string, string | number | boolean | undefined>,
): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined) {
      search.set(key, String(value));
    }
  }
  const serialized = search.toString();
  return serialized ? `?${serialized}` : "";
}

/** Parses the canonical host error body when a failed response carries one. */
export async function readErrorBody(
  response: Response,
): Promise<ErrorBody | undefined> {
  try {
    const parsed: unknown = await response.json();
    if (!isRecord(parsed)) {
      return undefined;
    }
    const { code, message, detail } = parsed;
    if (typeof code !== "string" || typeof message !== "string") {
      return undefined;
    }
    return {
      code: code as ErrorCode,
      message,
      detail: typeof detail === "string" ? detail : null,
    };
  } catch {
    return undefined;
  }
}
