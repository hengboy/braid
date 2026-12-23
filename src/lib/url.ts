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

/** True for empty URLs and the blank browser start page. */
export function isBlankBrowserUrl(url: string | null | undefined): boolean {
  const trimmed = (url ?? "").trim().toLowerCase();
  return trimmed === "" || trimmed === "about:blank";
}

/** Host portion of a URL, falling back to the original value when unparsable. */
export function urlHost(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}
