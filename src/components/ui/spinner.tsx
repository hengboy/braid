import {
  StatusIcon,
  type StatusIconSize,
} from "@/components/agentic/status-icon";

export type SpinnerProps = {
  className?: string;
  /** Accepted for backward compatibility; the loading ring has one shape. */
  circle?: boolean;
  /** Accessible label turned into `role="img"`; omitted hides the spinner. */
  label?: string;
  size?: StatusIconSize;
};

/**
 * Shared loading indicator. It delegates to the unified loading status ring,
 * which keeps the rotation on a compositor-only CSS transform.
 */
export function Spinner({ className, label, size = "md" }: SpinnerProps) {
  return (
    <StatusIcon
      kind="loading"
      size={size}
      label={label}
      className={className}
    />
  );
}
