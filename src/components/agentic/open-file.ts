/** How a file-path affordance was activated. */
export type OpenFileOptions = {
  /** A Cmd/Ctrl press asks the desktop's default handler for the file. */
  external?: boolean;
};

/**
 * Opens one file path, optionally at a line. Without `external` the path lands
 * in the right-pane file tab; with it the desktop may hand it to the OS.
 */
export type OpenFileHandler = (
  path: string,
  line?: number | null,
  options?: OpenFileOptions,
) => void;

const WINDOWS_DRIVE = /^[A-Za-z]:[\\/]/;

/**
 * Resolves a timeline path against the workspace root for an external open.
 * An absolute or UNC path passes through, an empty path or any `..` segment
 * disarms the request, and a relative path needs a non-empty root to join.
 */
export function externalFilePath(root: string, path: string): string | null {
  const trimmed = path.trim();
  if (!trimmed) {
    return null;
  }
  if (trimmed.split(/[\\/]/).includes("..")) {
    return null;
  }
  if (
    trimmed.startsWith("/") ||
    trimmed.startsWith("\\\\") ||
    WINDOWS_DRIVE.test(trimmed)
  ) {
    return trimmed;
  }
  const base = root.trim().replace(/\/+$/, "");
  if (!base) {
    return null;
  }
  return `${base}/${trimmed}`;
}
