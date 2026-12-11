import type { SubagentItem } from "@braid/protocol-ts";

export type SubagentSegment =
  | {
      /** One merged run of consecutive `message` or `reasoning` fragments. */
      kind: "message" | "reasoning";
      /** Stable key: the first contributing item's `item_id`. */
      key: string;
      /** Fragment texts concatenated with no separator, in ordinal order. */
      text: string;
      /** True when this segment holds one item whose text was truncated by the host. */
      truncated: boolean;
      item: SubagentItem;
    }
  | { kind: "tool"; key: string; item: SubagentItem }
  | { kind: "unknown"; key: string; item: SubagentItem };

function proseKind(item: SubagentItem): "message" | "reasoning" | null {
  return item.kind === "message" || item.kind === "reasoning"
    ? item.kind
    : null;
}

export function buildSubagentSegments(
  items: SubagentItem[],
): SubagentSegment[] {
  const ordered = [...items].sort(
    (a, b) => a.ordinal - b.ordinal || a.sequence - b.sequence,
  );
  const segments: SubagentSegment[] = [];

  for (const item of ordered) {
    const kind = proseKind(item);
    if (kind === null) {
      segments.push({
        kind: item.kind === "tool" ? "tool" : "unknown",
        key: item.item_id,
        item,
      });
      continue;
    }

    const last = segments[segments.length - 1];
    // Truncated items never merge, and a segment holding one never absorbs a neighbour.
    if (
      last !== undefined &&
      (last.kind === "message" || last.kind === "reasoning") &&
      last.kind === kind &&
      !last.truncated &&
      item.text_truncated !== true
    ) {
      last.text += item.text;
      continue;
    }

    segments.push({
      kind,
      key: item.item_id,
      text: item.text,
      truncated: item.text_truncated === true,
      item,
    });
  }

  return segments;
}
