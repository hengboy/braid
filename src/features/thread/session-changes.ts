import type { SubagentItem, SubagentSummary, Turn } from "@braid/protocol-ts";
import {
  type AttributedFileDiff,
  aggregateAttributedChangedFiles,
  attributeFileDiffs,
  type FileDiffEntry,
  mergeAttributedFiles,
  toolFileChangeEntry,
} from "@/components/agentic/tool-diff";
import { type Translate, translate } from "@/lib/i18n";
import { parseSubagentToolItem } from "./subagent-segments";

const englishT: Translate = (source, vars) => translate("en", source, vars);

/** Label of the main conversation's own edits. */
export const MAIN_CONTRIBUTOR_LABEL = "Main";

/** Attributed changed files for the whole session and for each turn row. */
export type SessionChangedFilesIndex = {
  session: AttributedFileDiff[];
  byTurn: Record<string, AttributedFileDiff[]>;
};

/** Display label of one child run, falling back to its prompt when untitled. */
function subagentLabel(run: SubagentSummary, t: Translate): string {
  const title = run.title.trim();
  if (title) {
    return title;
  }
  const prompt = run.prompt?.trim().split("\n")[0]?.trim();
  return prompt || t("Subagent");
}

/** Host-projected child edits, or the live items when the projection is still empty. */
function subagentChangedFiles(
  run: SubagentSummary,
  items: readonly SubagentItem[] | undefined,
  workspaceRoots: readonly string[],
  t: Translate,
): AttributedFileDiff[] {
  const projected = run.changed_files ?? [];
  const identity = {
    kind: "subagent" as const,
    subagentId: run.subagent_id,
    label: subagentLabel(run, t),
  };
  if (projected.length > 0) {
    const entries = projected
      .map((change) => toolFileChangeEntry(change, workspaceRoots))
      .filter((entry): entry is FileDiffEntry => entry !== null);
    return attributeFileDiffs(entries, identity);
  }
  if (items && items.length > 0) {
    const tools = items
      .filter((item) => item.kind === "tool")
      .map((item) => parseSubagentToolItem(item));
    return aggregateAttributedChangedFiles(tools, workspaceRoots, identity);
  }
  return [];
}

/**
 * Aggregates the changed files of the main conversation and every subagent run
 * by workspace path, keyed by `subagent_id` alone for child ownership.
 *
 * A child's host projection wins over live items, so a reopened historical
 * thread never needs an N+1 history read; live items only fill a run whose
 * completion frame arrived before the host projected its files. Turn rows take
 * the main turn's own tools plus every child run launched by that turn.
 */
export function buildSessionChangedFilesIndex({
  turns,
  subagents = [],
  subagentItemsByRun = {},
  workspaceRoots = [],
  t = englishT,
}: {
  turns: readonly Turn[];
  subagents?: readonly SubagentSummary[];
  subagentItemsByRun?: Record<string, SubagentItem[]>;
  workspaceRoots?: readonly (string | null | undefined)[];
  t?: Translate;
}): SessionChangedFilesIndex {
  const roots = workspaceRoots.filter(
    (root): root is string => typeof root === "string" && root.trim() !== "",
  );
  const session = new Map<string, AttributedFileDiff>();
  const byTurn = new Map<string, Map<string, AttributedFileDiff>>();
  const turnMap = (turnId: string) => {
    let map = byTurn.get(turnId);
    if (!map) {
      map = new Map();
      byTurn.set(turnId, map);
    }
    return map;
  };

  for (const turn of turns) {
    if (turn.rolled_back_at != null) {
      continue;
    }
    const main = aggregateAttributedChangedFiles(turn.tool_calls ?? [], roots, {
      kind: "main",
      label: t("Main"),
      turnOrdinal: turn.ordinal,
    });
    mergeAttributedFiles(session, main);
    const turnFiles = turnMap(turn.turn_id);
    mergeAttributedFiles(turnFiles, main);
  }

  for (const run of subagents) {
    const files = subagentChangedFiles(
      run,
      subagentItemsByRun[run.subagent_id],
      roots,
      t,
    );
    if (files.length === 0) {
      continue;
    }
    mergeAttributedFiles(session, files);
    if (run.parent_turn_id) {
      mergeAttributedFiles(turnMap(run.parent_turn_id), files);
    }
  }

  return {
    session: Array.from(session.values()),
    byTurn: Object.fromEntries(
      Array.from(byTurn, ([turnId, files]) => [
        turnId,
        Array.from(files.values()),
      ]),
    ),
  };
}

/** One turn's attributed files, or an empty list when it wrote none. */
export function turnChangedFiles(
  index: SessionChangedFilesIndex,
  turnId: string,
): AttributedFileDiff[] {
  return index.byTurn[turnId] ?? [];
}

/** The newest completed turn that can carry the final delivery card. */
export function finalCompletedTurn(turns: readonly Turn[]): Turn | undefined {
  for (let index = turns.length - 1; index >= 0; index -= 1) {
    const turn = turns[index];
    if (
      turn.status === "completed" &&
      turn.rolled_back_at == null &&
      turn.queue_position == null
    ) {
      return turn;
    }
  }
  return undefined;
}
