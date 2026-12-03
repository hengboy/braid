import { TriangleAlert } from "lucide-react";
import type { DesktopEnvironment } from "@/platform";

export type SidebarArchitectureWarningProps = {
  environment: DesktopEnvironment | null;
};

/**
 * Warns when the running desktop binary is an x86_64 build on Apple-Silicon
 * hardware, where the arm64 build performs better. Detection failures simply
 * render nothing and leave the footer usable.
 */
export function SidebarArchitectureWarning({
  environment,
}: SidebarArchitectureWarningProps) {
  if (environment?.arch !== "x86_64" || environment.appleSilicon !== true) {
    return null;
  }
  return (
    <p
      role="status"
      className="mx-2 mb-1 flex items-start gap-1 rounded-md border border-warning/40 bg-warning-surface px-1.5 py-1 text-[0.65rem] text-foreground"
    >
      <TriangleAlert
        aria-hidden="true"
        className="mt-0.5 size-3 shrink-0 text-warning"
      />
      <span>
        This x86_64 build runs on Apple Silicon. Install the arm64 build for
        faster native performance.
      </span>
    </p>
  );
}
