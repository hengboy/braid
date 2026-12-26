import type {
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
} from "@braid/protocol-ts";
import { RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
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
  className?: string;
};

type Feedback = { tone: "success" | "danger"; message: string };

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
  className,
}: PluginPanelViewProps) {
  const [panel, setPanel] = useState<PluginPanelRenderResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [retryTick, setRetryTick] = useState(0);
  const [feedback, setFeedback] = useState<Feedback | null>(null);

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
        setError(failureOr(caught, "Could not render plugin panel."));
        setPanel(null);
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [
    client,
    panelId,
    pluginKey,
    projectId,
    retryTick,
    scope,
    surface,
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
          },
        );
        if (result.nodes) {
          setPanel((current) => ({
            title: current?.title ?? title ?? "",
            nodes: result.nodes ?? [],
            updated_at: Date.now(),
          }));
        }
        if (result.message) {
          setFeedback({
            tone: result.ok ? "success" : "danger",
            message: result.message,
          });
        } else if (!result.ok) {
          setFeedback({ tone: "danger", message: "Plugin action failed." });
        }
      } catch (caught: unknown) {
        setFeedback({
          tone: "danger",
          message: failureOr(caught, "Plugin action failed."),
        });
      }
    },
    [client, panelId, pluginKey, projectId, scope, surface, threadId, title],
  );

  const heading = panel?.title || title || "Plugin panel";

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
          Refresh
        </Button>
      </header>

      {feedback ? (
        <div
          role={feedback.tone === "danger" ? "alert" : "status"}
          className={cn(
            "rounded-lg border px-3 py-2 text-xs",
            feedback.tone === "danger"
              ? "border-danger/35 bg-danger-surface text-danger"
              : "border-success/35 bg-success-surface text-success",
          )}
        >
          {feedback.message}
        </div>
      ) : null}

      {loading && !panel ? (
        <div
          role="status"
          className="flex flex-col gap-2"
          aria-label="Loading plugin panel"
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
              Retry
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
              This panel has no content yet.
            </p>
          ) : (
            <PluginComponentsRenderer
              nodes={panel.nodes}
              onAction={handleAction}
            />
          )}
        </>
      ) : null}
    </section>
  );
}
