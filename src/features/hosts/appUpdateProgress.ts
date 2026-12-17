import type { AppUpdateProgress } from "@/platform";

/** Formats a byte count for compact update-progress labels. */
export function formatByteCount(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(1)} ${units[index]}`;
}

/** Returns the download percentage when the total length is known. */
export function downloadPercent(progress: AppUpdateProgress): number | null {
  const length = progress.contentLength;
  if (length === null || length <= 0) {
    return null;
  }
  return Math.min(
    100,
    Math.max(0, Math.round((progress.downloaded / length) * 100)),
  );
}

/** Labels download progress as a percentage or a formatted byte count. */
export function downloadLabel(progress: AppUpdateProgress): string {
  const percent = downloadPercent(progress);
  return percent !== null
    ? `${percent}%`
    : formatByteCount(progress.downloaded);
}
