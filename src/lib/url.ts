/**
 * The one predicate for a navigable external link.
 *
 * A recorded host value becomes a link only when it parses as an absolute
 * `http` or `https` URL; every other scheme, and a value that does not parse,
 * stays plain text.
 */
export function isHttpUrl(raw: string): boolean {
  try {
    const url = new URL(raw);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}
