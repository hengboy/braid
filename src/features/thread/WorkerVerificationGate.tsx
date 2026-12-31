import type { AgentTeamVerificationResult } from "@braid/protocol-ts";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

function verificationDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) {
    return "0ms";
  }
  if (ms < 1000) {
    return `${Math.round(ms)}ms`;
  }
  return `${(ms / 1000).toFixed(1)}s`;
}

/**
 * Verification Gate result block shared by the main-timeline worker card and
 * the route-B worker panel: overall pass/fail, per-command status with exit code
 * or timeout and duration, plus the bounded output preview.
 */
export function WorkerVerificationGate({
  results,
}: {
  results: readonly AgentTeamVerificationResult[];
}) {
  const t = useT();
  if (results.length === 0) {
    return null;
  }
  const passed = results.every((result) => result.passed);
  return (
    <div
      data-testid="agent-worker-verification"
      data-verification-passed={passed ? "true" : "false"}
      className={cn(
        "flex flex-wrap items-start gap-2 rounded-md border px-2.5 py-1.5 text-[11px]",
        passed
          ? "border-success/35 bg-success-surface text-success"
          : "border-danger/35 bg-danger-surface text-danger",
      )}
    >
      <strong className="shrink-0">
        {passed ? t("Verification Gate passed") : t("Verification Gate failed")}
      </strong>
      <span className="flex min-w-0 flex-col gap-1">
        {results.map((result, index) => (
          <span
            key={`${result.command}:${index}`}
            data-agent-worker-verification-command={result.command}
            title={result.output_preview || undefined}
            className="min-w-0 font-mono break-all"
          >
            {result.command} {result.passed ? "✓" : "✗"}
            {` (${verificationDuration(result.duration_ms)}${
              result.passed
                ? ""
                : `, ${
                    result.timed_out
                      ? t("Timed out")
                      : t("exit {code}", {
                          code: result.exit_code ?? "?",
                        })
                  }`
            })`}
            {result.output_preview?.trim() ? (
              <span
                data-agent-worker-verification-output
                className="mt-0.5 block max-h-24 overflow-y-auto font-mono text-[10px] break-words whitespace-pre-wrap opacity-80"
              >
                {result.output_preview.trim()}
              </span>
            ) : null}
          </span>
        ))}
      </span>
    </div>
  );
}
