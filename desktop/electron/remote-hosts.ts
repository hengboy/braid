/** Actionable guidance for remote peers that reject the desktop origin. */
export function originRejectionHint(origin: string): string {
  return `The remote host rejected the desktop origin ${origin}. Add ${origin} to allowed_origins in its config.toml and restart the remote host.`;
}

/** Turn a remote connection failure into an actionable origin hint when useful. */
export function actionableRemoteError(
  message: string,
  origin = "app://braid",
): string {
  const lower = message.toLowerCase();
  if (
    lower.includes("origin") ||
    lower.includes("403") ||
    lower.includes("forbidden") ||
    lower.includes("failed to fetch") ||
    lower.includes("connection closed") ||
    lower.includes("socket error")
  ) {
    return `${message}. ${originRejectionHint(origin)}`;
  }
  return message;
}
