/** Replaces the row with the same identity or appends it, without mutating the input. */
export function upsertById<T>(
  items: T[],
  item: T,
  id: (candidate: T) => string,
): T[] {
  const index = items.findIndex((candidate) => id(candidate) === id(item));
  if (index === -1) {
    return [...items, item];
  }
  const next = items.slice();
  next[index] = item;
  return next;
}
