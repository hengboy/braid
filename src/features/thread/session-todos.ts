import type {
  ToolCallProgress,
  ToolTodoItem,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";

/**
 * The todo list one planning tool invocation wrote, or `null` when every
 * invocation in `tools` reported no steps.
 */
function lastWrittenTodos(
  tools: readonly ToolCallProgress[],
): ToolTodoItem[] | null {
  for (let index = tools.length - 1; index >= 0; index -= 1) {
    const todos = tools[index]?.metadata?.todos ?? [];
    if (todos.length > 0) {
      return todos;
    }
  }
  return null;
}

/**
 * The todo list the selected conversation's planning tool last wrote, whether
 * it came from a persisted turn or the live hot buffer.
 *
 * A planning tool rewrites the whole list on every invocation, so the newest
 * non-empty write is the conversation's current task state; nothing is merged
 * and no history is kept. The live turn outranks persisted turns, so a running
 * turn that has not written yet keeps showing the previous turn's list, and a
 * conversation that never wrote one reports `null` (the card then renders no
 * Steps section at all). Rolled-back turns are skipped because the timeline
 * no longer shows them.
 */
export function latestSessionTodos(
  turns: readonly Turn[],
  hot?: Pick<TurnHotSnapshot, "active_tools"> | null,
): ToolTodoItem[] | null {
  const live = hot ? lastWrittenTodos(hot.active_tools) : null;
  if (live) {
    return live;
  }
  const ordered = turns
    .filter((turn) => turn.rolled_back_at == null)
    .sort((a, b) => a.ordinal - b.ordinal);
  for (let index = ordered.length - 1; index >= 0; index -= 1) {
    const todos = lastWrittenTodos(ordered[index]?.tool_calls ?? []);
    if (todos) {
      return todos;
    }
  }
  return null;
}
