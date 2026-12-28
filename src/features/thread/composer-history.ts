import type { Turn } from "@braid/protocol-ts";

/**
 * User-entered prompts of one conversation, oldest first, for ArrowUp recall
 * in the composer. Wake turns started by the host are not user input, and a
 * prompt with no text cannot fill an empty field.
 */
export function composerUserInputHistory(
  turns: readonly Turn[],
  queuedTurns: readonly Turn[] = [],
): string[] {
  const byId = new Map<string, Turn>();
  for (const turn of turns) {
    byId.set(turn.turn_id, turn);
  }
  for (const turn of queuedTurns) {
    byId.set(turn.turn_id, turn);
  }
  return Array.from(byId.values())
    .filter(
      (turn) =>
        turn.origin !== "background_wake" && turn.origin !== "directed_wake",
    )
    .sort((left, right) => left.ordinal - right.ordinal)
    .map((turn) => turn.user_message.text)
    .filter((text) => text.trim().length > 0);
}
