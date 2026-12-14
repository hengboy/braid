export type ListContinuation = { text: string; caret: number };

type Marker = {
  /** Index where the marker starts, after any leading indentation. */
  start: number;
  /** Index just past the marker, including its separator space. */
  end: number;
  /** Marker for the next line, without indentation. */
  next: string;
};

/** Advances one alphabetic marker, wrapping `z` to `a` and `Z` to `A`. */
function nextLetter(letter: string): string {
  const base = letter === letter.toUpperCase() ? "A".charCodeAt(0) : 97;
  const offset = (letter.charCodeAt(0) - base + 1) % 26;
  return String.fromCharCode(base + offset);
}

/** The supported marker at the start of `line`, or null when there is none. */
function markerAt(line: string): Marker | null {
  const indent = /^[ \t]*/.exec(line)?.[0].length ?? 0;
  const rest = line.slice(indent);

  const ordered = /^(\d+)([.)]) /.exec(rest);
  if (ordered) {
    return {
      start: indent,
      end: indent + ordered[0].length,
      next: `${Number(ordered[1]) + 1}${ordered[2]} `,
    };
  }

  // Chinese enumeration: the separator may stand on its own, so the next line
  // always restores the conventional trailing space.
  const chinese = /^(\d+)、 ?/.exec(rest);
  if (chinese) {
    return {
      start: indent,
      end: indent + chinese[0].length,
      next: `${Number(chinese[1]) + 1}、 `,
    };
  }

  const alphabetic = /^([a-zA-Z])([.)]) /.exec(rest);
  if (alphabetic) {
    return {
      start: indent,
      end: indent + alphabetic[0].length,
      next: `${nextLetter(alphabetic[1])}${alphabetic[2]} `,
    };
  }

  const bullet = /^([-*+]) /.exec(rest);
  if (bullet) {
    return {
      start: indent,
      end: indent + bullet[0].length,
      next: `${bullet[1]} `,
    };
  }

  return null;
}

/** Next list marker for a Shift+Enter at `caret`, or null when the line is not a list. */
export function continueListPrefix(
  text: string,
  caret: number,
): ListContinuation | null {
  const position = Math.max(0, Math.min(caret, text.length));
  const lineStart = text.lastIndexOf("\n", position - 1) + 1;
  const line = text.slice(lineStart, position);
  const marker = markerAt(line);
  if (!marker) {
    return null;
  }

  const breakIndex = text.indexOf("\n", position);
  const lineEnd = breakIndex === -1 ? text.length : breakIndex;
  // An item holding only its marker exits the list: delete the marker itself
  // and keep the line break that already ends the line, so no blank line
  // appears. The rebuilt field adds a placeholder break for a trailing newline,
  // which is what lets the caret and the next keystroke stay on that line.
  if (lineEnd === position && marker.end === line.length) {
    const markerStart = lineStart + marker.start;
    return {
      text: `${text.slice(0, markerStart)}${text.slice(position)}`,
      caret: markerStart,
    };
  }

  const indent = line.slice(0, marker.start);
  const continuation = `\n${indent}${marker.next}`;
  return {
    text: `${text.slice(0, position)}${continuation}${text.slice(position)}`,
    caret: position + continuation.length,
  };
}
