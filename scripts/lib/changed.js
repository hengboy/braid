/**
 * Pure helpers for turning Git output into the changed-file set the runner
 * hands to diff-scoped checks. No filesystem or process access lives here so
 * the selection rules can be unit-tested in isolation.
 */

/**
 * Parse newline-separated `git --name-only` output into repo-relative paths.
 * Blank lines are dropped, Windows separators are normalized to `/`, and
 * duplicates are collapsed.
 *
 * @param {string} output
 * @returns {string[]}
 */
export function parseChangedFiles(output) {
  const seen = new Set();
  for (const line of String(output ?? "").split("\n")) {
    const file = line.trim().replace(/\\/g, "/");
    if (file.length > 0) seen.add(file);
  }
  return [...seen];
}

/**
 * Union any number of path groups into one sorted, de-duplicated set.
 *
 * @param {...string[]} groups
 * @returns {string[]}
 */
export function mergeChangedFiles(...groups) {
  const seen = new Set();
  for (const group of groups) {
    for (const file of group) {
      if (typeof file === "string" && file.length > 0) seen.add(file);
    }
  }
  return [...seen].sort();
}

/**
 * Serialize a changed-file set for `BRAID_VERIFY_CHANGED_FILES`.
 * The contract is one repo-relative path per line and no trailing newline.
 *
 * @param {string[]} files
 * @returns {string}
 */
export function changedFilesEnv(files) {
  return files.join("\n");
}
