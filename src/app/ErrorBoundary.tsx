import { Component, type ErrorInfo, type ReactNode } from "react";
import {
  I18nProvider,
  readStoredLanguage,
  type Translate,
  translate,
  useT,
} from "../lib/i18n";
import type { Platform } from "../platform/types";

const MAX_DETAIL_CHARS = 4000;

/** English fallback for pure helpers called outside a provider. */
const english: Translate = (source, vars) => translate("en", source, vars);

/** Formats an arbitrary thrown value into a short headline plus stack/detail text. */
export function formatErrorDetails(
  error: unknown,
  t: Translate = english,
): {
  message: string;
  detail: string;
} {
  if (error instanceof Error) {
    const message = error.message || error.name || t("Unexpected error");
    const stack = error.stack ?? `${error.name}: ${message}`;
    return { message, detail: stack.slice(0, MAX_DETAIL_CHARS) };
  }
  const text = typeof error === "string" ? error : String(error);
  return {
    message: text || t("Unexpected error"),
    detail: text.slice(0, MAX_DETAIL_CHARS),
  };
}

/**
 * Single frontend error reporting entry point. Forwards bounded diagnostics to
 * the desktop shell's redacted log when available and mirrors to `console.error`.
 */
export function reportWorkbenchError(
  adapter: Pick<Platform, "logWebview"> | null | undefined,
  source: string,
  error: unknown,
  extra?: string,
): void {
  const { message, detail } = formatErrorDetails(error);
  const fullDetail = extra
    ? `${detail}\n${extra}`.slice(0, MAX_DETAIL_CHARS)
    : detail;
  const headline = `${source}: ${message}`;
  console.error(`[braid.webview] ${headline}`, fullDetail);
  if (adapter?.logWebview) {
    void adapter.logWebview("error", headline, fullDetail).catch(() => {
      // Reporting failures must never recurse into another unhandled rejection.
    });
  }
}

export type FatalShellProps = {
  title?: string;
  message: string;
  detail?: string;
  onReload: () => void;
};

/**
 * Dependency-free recovery shell rendered when React hits an uncaught render
 * error or bootstrap fails, preventing a permanent unrecoverable blank screen.
 */
export function FatalShell({
  title,
  message,
  detail,
  onReload,
}: FatalShellProps) {
  const t = useT();
  const resolvedTitle = title ?? t("Braid encountered a display error");
  const handleCopy = () => {
    const payload = detail
      ? `${resolvedTitle}\n${message}\n\n${detail}`
      : `${resolvedTitle}\n${message}`;
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(payload).catch(() => {});
    }
  };

  return (
    <div
      role="alert"
      className="flex min-h-screen w-full items-center justify-center bg-background p-6 text-foreground"
    >
      <div className="flex w-full max-w-lg flex-col gap-4 rounded-xl border border-border bg-surface-muted/80 p-6 shadow-lg">
        <div className="flex flex-col gap-1">
          <h1 className="text-base font-semibold text-foreground">
            {resolvedTitle}
          </h1>
          <p className="text-sm text-muted-foreground">{message}</p>
        </div>
        {detail ? (
          <pre className="max-h-48 overflow-auto rounded-lg border border-border/60 bg-background/80 p-3 font-mono text-xs whitespace-pre-wrap text-muted-foreground">
            {detail}
          </pre>
        ) : null}
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={onReload}
            className="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground transition-opacity hover:opacity-90"
          >
            {t("Reload window")}
          </button>
          <button
            type="button"
            onClick={handleCopy}
            className="rounded-md border border-border px-3 py-1.5 text-xs font-medium text-foreground transition-colors hover:bg-accent"
          >
            {t("Copy diagnostics")}
          </button>
        </div>
      </div>
    </div>
  );
}

type WorkbenchErrorBoundaryProps = {
  children: ReactNode;
  onError?: (error: Error, info: ErrorInfo) => void;
  onReload: () => void;
};

type WorkbenchErrorBoundaryState = {
  error: Error | null;
  componentStack: string | null;
};

/**
 * Root React error boundary so an uncaught render error falls back to a
 * recoverable screen instead of unmounting `#root` to a black background.
 */
export class WorkbenchErrorBoundary extends Component<
  WorkbenchErrorBoundaryProps,
  WorkbenchErrorBoundaryState
> {
  state: WorkbenchErrorBoundaryState = { error: null, componentStack: null };

  static getDerivedStateFromError(
    error: Error,
  ): Partial<WorkbenchErrorBoundaryState> {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    this.setState({ componentStack: info.componentStack ?? null });
    this.props.onError?.(error, info);
  }

  render(): ReactNode {
    if (this.state.error) {
      const language = readStoredLanguage();
      const { message, detail } = formatErrorDetails(this.state.error, (s, v) =>
        translate(language, s, v),
      );
      const combinedDetail = this.state.componentStack
        ? `${detail}\n${this.state.componentStack}`.slice(0, MAX_DETAIL_CHARS)
        : detail;
      return (
        <I18nProvider language={readStoredLanguage()}>
          <FatalShell
            message={message}
            detail={combinedDetail}
            onReload={this.props.onReload}
          />
        </I18nProvider>
      );
    }
    return this.props.children;
  }
}
