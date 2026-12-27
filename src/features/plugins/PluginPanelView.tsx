import type {
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
  PluginUiDialog,
  PluginUiNavigation,
} from "@braid/protocol-ts";
import { RefreshCw } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { PluginComponentsRenderer } from "./PluginComponentsRenderer";

export type PluginPanelClient = {
  renderPluginPanel: (
    key: string,
    panelId: string,
    request?: PluginPanelRenderRequest,
  ) => Promise<PluginPanelRenderResponse>;
  invokePluginPanelAction: (
    key: string,
    panelId: string,
    request: PluginPanelActionRequest,
  ) => Promise<PluginPanelActionResponse>;
};

export type PluginPanelViewProps = {
  client: PluginPanelClient;
  pluginKey: string;
  panelId: string;
  title?: string;
  threadId?: string | null;
  projectId?: string | null;
  /** Host surface requesting the render, e.g. `settings_section`. */
  surface?: string | null;
  /** Scope of a settings section render, e.g. `global`, `project`, `thread`. */
  scope?: string | null;
  /** Settings tab requested by navigation, e.g. `policy`. */
  tab?: string | null;
  /** Handles a controlled navigation intent returned by a plugin action. */
  onNavigation?: (navigation: PluginUiNavigation) => void;
  /** Host plugin revision; a change refetches the panel without remounting it. */
  revision?: number;
  className?: string;
};

type FeedbackTone = "success" | "info" | "warning" | "danger";

type Feedback = { tone: FeedbackTone; message: string };

function toastTone(tone: string | null | undefined): FeedbackTone {
  switch ((tone ?? "").toLowerCase()) {
    case "success":
      return "success";
    case "warning":
      return "warning";
    case "error":
    case "danger":
      return "danger";
    case "info":
    default:
      return "info";
  }
}

function feedbackClass(tone: FeedbackTone): string {
  switch (tone) {
    case "success":
      return "border-success/35 bg-success-surface text-success";
    case "warning":
      return "border-warning/35 bg-warning-surface text-warning";
    case "danger":
      return "border-danger/35 bg-danger-surface text-danger";
    case "info":
    default:
      return "border-accent/35 bg-accent/15 text-accent";
  }
}

/** Width class shared by host and panel dialogs returned from plugins. */
export function pluginDialogWidthClass(
  size: string | null | undefined,
): string {
  switch ((size ?? "").toLowerCase()) {
    case "sm":
      return "w-[24rem] max-w-[92vw]";
    case "lg":
      return "w-[45rem] max-w-[92vw]";
    case "xl":
      return "w-[40rem] max-w-[92vw]";
    case "md":
    default:
      return "w-[32rem] max-w-[92vw]";
  }
}

/**
 * Generic right-hand Workbench host for one `sandboxed-ui` plugin panel. It
 * renders the host-provided component tree, refreshes on demand and folds
 * action responses back into the live tree without reloading the app.
 */
export function PluginPanelView({
  client,
  pluginKey,
  panelId,
  title,
  threadId,
  projectId,
  surface,
  scope,
  tab,
  onNavigation,
  revision,
  className,
}: PluginPanelViewProps) {
  const { language, t } = useI18n();
  const [panel, setPanel] = useState<PluginPanelRenderResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [retryTick, setRetryTick] = useState(0);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const [dialog, setDialog] = useState<PluginUiDialog | null>(null);
  const lastRevisionRef = useRef(revision);

  // The shared Dialog primitive owns Escape for the modal itself; registering
  // the open dialog with the escape layer too keeps the topmost-only rule
  // when this panel sits above another non-modal layer that handles Escape.
  useEscapeDismiss(dialog !== null, () => setDialog(null));

  // A host plugin revision bump (e.g. `host.ui.invalidate`) refetches the panel
  // while keeping the current panel and any open dialog state intact.
  useEffect(() => {
    if (lastRevisionRef.current === revision) {
      return;
    }
    lastRevisionRef.current = revision;
    setRetryTick((tick) => tick + 1);
  }, [revision]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    void client
      .renderPluginPanel(pluginKey, panelId, {
        thread_id: threadId ?? null,
        project_id: projectId ?? null,
        surface: surface ?? null,
        scope: scope ?? null,
        locale: language,
        tab: tab ?? null,
      })
      .then((response) => {
        if (cancelled) {
          return;
        }
        setPanel(response);
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setError(failureOr(caught, t("Could not render plugin panel.")));
        setPanel(null);
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [
    client,
    language,
    panelId,
    pluginKey,
    projectId,
    retryTick,
    scope,
    surface,
    tab,
    threadId,
  ]);

  const handleAction = useCallback(
    async (actionId: string, payload?: Record<string, unknown>) => {
      setFeedback(null);
      try {
        const result = await client.invokePluginPanelAction(
          pluginKey,
          panelId,
          {
            action_id: actionId,
            payload: payload ?? {},
            thread_id: threadId ?? null,
            project_id: projectId ?? null,
            surface: surface ?? null,
            scope: scope ?? null,
            locale: language,
            tab: tab ?? null,
          },
        );
        if (result.nodes) {
          setPanel((current) => ({
            title: current?.title ?? title ?? "",
            nodes: result.nodes ?? [],
            updated_at: Date.now(),
          }));
        }
        if (result.dialog) {
          setDialog(result.dialog);
        } else if (result.close_dialog) {
          setDialog(null);
        }
        if (result.toast) {
          setFeedback({
            tone: toastTone(result.toast.tone),
            message: result.toast.message,
          });
        } else if (result.message) {
          setFeedback({
            tone: result.ok ? "success" : "danger",
            message: result.message,
          });
        } else if (!result.ok) {
          setFeedback({ tone: "danger", message: t("Plugin action failed.") });
        }
        if (result.navigation) {
          onNavigation?.(result.navigation);
        }
      } catch (caught: unknown) {
        setFeedback({
          tone: "danger",
          message: failureOr(caught, t("Plugin action failed.")),
        });
      }
    },
    [
      client,
      language,
      onNavigation,
      panelId,
      pluginKey,
      projectId,
      scope,
      surface,
      tab,
      threadId,
      title,
    ],
  );

  const heading = panel?.title || title || t("Plugin panel");

  return (
    <section
      className={cn(
        "flex min-h-0 min-w-0 flex-1 flex-col gap-3 p-3 text-foreground",
        className,
      )}
      aria-label={heading}
    >
      <header className="flex items-center justify-between gap-2 border-b border-border pb-2">
        <h2 className="min-w-0 truncate text-sm font-semibold text-foreground">
          {heading}
        </h2>
        <Button
          size="sm"
          variant="ghost"
          disabled={loading}
          onClick={() => setRetryTick((tick) => tick + 1)}
        >
          <RefreshCw aria-hidden="true" className="size-3.5" />
          {t("Refresh")}
        </Button>
      </header>

      {feedback ? (
        <div
          role={feedback.tone === "danger" ? "alert" : "status"}
          className={cn(
            "rounded-lg border px-3 py-2 text-xs",
            feedbackClass(feedback.tone),
          )}
        >
          {feedback.message}
        </div>
      ) : null}

      {loading && !panel ? (
        <div
          role="status"
          className="flex flex-col gap-2"
          aria-label={t("Loading plugin panel")}
        >
          <Skeleton className="h-5 w-1/3 rounded-md" />
          <Skeleton className="h-20 w-full rounded-card" />
          <Skeleton className="h-9 w-24 rounded-md" />
        </div>
      ) : error && !panel ? (
        <div
          role="alert"
          className="flex flex-col gap-2 rounded-card border border-danger/35 bg-danger-surface p-3 text-xs text-danger"
        >
          <span>{error}</span>
          <div>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setRetryTick((tick) => tick + 1)}
            >
              {t("Retry")}
            </Button>
          </div>
        </div>
      ) : panel ? (
        <>
          {error ? (
            <div
              role="alert"
              className="rounded-lg border border-danger/35 bg-danger-surface px-3 py-2 text-xs text-danger"
            >
              {error}
            </div>
          ) : null}
          {panel.nodes.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("This panel has no content yet.")}
            </p>
          ) : (
            <PluginComponentsRenderer
              nodes={panel.nodes}
              onAction={handleAction}
            />
          )}
        </>
      ) : null}

      {dialog ? (
        <Dialog
          open
          onOpenChange={(open) => {
            if (!open) {
              setDialog(null);
            }
          }}
          title={dialog.title}
          description={dialog.description ?? undefined}
          className={pluginDialogWidthClass(dialog.size)}
        >
          <PluginComponentsRenderer
            nodes={dialog.nodes}
            onAction={handleAction}
          />
        </Dialog>
      ) : null}
    </section>
  );
}
