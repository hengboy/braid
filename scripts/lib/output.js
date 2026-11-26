/**
 * Pure helpers for bounding and formatting check output. Keeping them here
 * makes the truncation contract independently testable.
 */

/**
 * Return the last `limit` lines of `text`, normalizing CRLF/CR first.
 * A single trailing newline does not count as an extra empty line.
 *
 * @param {string} text
 * @param {number} limit
 * @returns {string[]}
 */
export function tailLines(text, limit) {
  if (!Number.isInteger(limit) || limit <= 0) return [];
  const lines = String(text ?? "")
    .replace(/\r\n/g, "\n")
    .replace(/\r/g, "\n")
    .split("\n");
  if (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
  return lines.slice(-limit);
}

/**
 * Render an argv array so the printed command can be pasted back into a shell.
 *
 * @param {string[]} command
 * @returns {string}
 */
export function formatCommand(command) {
  return command
    .map((arg) => {
      const value = String(arg);
      return /[\s"'$`\\]/.test(value) ? JSON.stringify(value) : value;
    })
    .join(" ");
}
