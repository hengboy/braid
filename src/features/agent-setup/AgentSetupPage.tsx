import type {
  AgentSessionsHistoryAdoptResult,
  AgentSessionsHistoryScanResult,
  Project,
  ProviderSummary,
} from "@braid/protocol-ts";
import { ArrowLeft, Check, ChevronDown, ChevronRight } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { CopyButton } from "@/components/agentic/copy-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import { AgentHistoryPanel } from "./AgentHistoryPanel";
import {
  AGENT_SETUP_COMMANDS,
  FIRST_CLASS_PROVIDER_ORDER,
  isFirstClassProvider,
  providerDisplayName,
  providerHealthLabel,
  providerSetupActionLabel,
} from "./commands";

/** Completion payload handed to the workbench once the guide closes. */
export type AgentSetupCompleteResult = {
  providerId?: string;
  importedProjects?: Project[];
  importedProjectsCount?: number;
  importedThreads?: number;
  skippedThreads?: number;
};

/** Workbench summary banner persisted after a first-run completion. */
export type AgentSetupSummary = {
  providerName?: string;
  importedProjects: number;
  importedThreads: number;
  skippedThreads?: number;
};

export type AgentSetupPageProps = {
  /** Current host provider catalog; empty or undefined renders the checking view. */
  providers?: readonly ProviderSummary[];
  /** Provider row requested by a manual Settings entry point. */
  initialProviderId?: string;
  onComplete: (result: AgentSetupCompleteResult) => void;
  onRefreshProviders: () => Promise<unknown> | unknown;
  onScanAgentSessions: () =>
    | Promise<AgentSessionsHistoryScanResult>
    | AgentSessionsHistoryScanResult;
  onAdoptAgentSession: (
    key: string,
  ) =>
    | Promise<AgentSessionsHistoryAdoptResult>
    | AgentSessionsHistoryAdoptResult;
  onOpenImportedThread?: (result: AgentSessionsHistoryAdoptResult) => void;
  onOpenHistoryThread?: (threadId: string, projectId: string) => void;
  /** Present only when the guide was reopened manually from Settings. */
  onCancel?: () => void;
};

function SkeletonRows({ count = 4 }: { count?: number }) {
  return (
    <div className="flex flex-col gap-2" aria-hidden="true">
      {Array.from({ length: count }, (_, index) => (
        <Skeleton
          key={index}
          className="h-[62px] rounded-card border border-border bg-surface-muted/60"
        />
      ))}
    </div>
  );
}

function CommandRow({ command }: { command: string }) {
  const t = useT();
  return (
    <div className="flex items-center gap-2 rounded-md border border-border bg-surface-muted px-2.5 py-2">
      <code className="min-w-0 flex-1 font-mono text-xs break-all text-foreground select-all">
        {command}
      </code>
      <CopyButton text={command} label={t("Copy command")} />
    </div>
  );
}

function SetupProgress({
  step,
  onCancel,
  disabled,
}: {
  step: 1 | 2;
  onCancel: () => void;
  disabled: boolean;
}) {
  const t = useT();
  return (
    <div className="flex items-center justify-between gap-2">
      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        <span>{step === 1 ? t("Step 1 of 2") : t("Step 2 of 2")}</span>
        <span className="flex items-center gap-1" aria-hidden="true">
          <span
            className={cn(
              "size-1.5 rounded-full",
              step === 2 ? "bg-success" : "bg-accent",
            )}
          />
          <span
            className={cn(
              "size-1.5 rounded-full",
              step === 2 ? "bg-accent" : "bg-border-strong",
            )}
          />
        </span>
      </div>
      <Button size="sm" variant="ghost" disabled={disabled} onClick={onCancel}>
        {t("Cancel")}
      </Button>
    </div>
  );
}

function ProviderSetupPanel({
  provider,
  rechecking,
  disabled,
  onRecheck,
  onCancel,
}: {
  provider: ProviderSummary;
  rechecking: boolean;
  disabled: boolean;
  onRecheck: () => void;
  onCancel: () => void;
}) {
  const t = useT();
  const name = providerDisplayName(provider);
  const status = provider.health.status;
  const detail =
    provider.health.detail?.trim() || provider.version?.trim() || "";
  const command = AGENT_SETUP_COMMANDS[provider.provider_id];

  if (!command) {
    return (
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <div className="flex items-center justify-end">
          <Button
            size="sm"
            variant="ghost"
            disabled={disabled}
            onClick={onCancel}
          >
            {t("Cancel")}
          </Button>
        </div>
        <p className="text-sm text-muted-foreground">
          {t("Set up this agent in Settings → Providers.")}
        </p>
      </div>
    );
  }

  if (status === "error") {
    return (
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <div className="flex items-center justify-end">
          <Button
            size="sm"
            variant="ghost"
            disabled={disabled}
            onClick={onCancel}
          >
            {t("Cancel")}
          </Button>
        </div>
        <p className="text-sm font-medium text-foreground">
          {t("Could not check {name}", { name })}
        </p>
        {detail ? (
          <p className="text-xs text-muted-foreground">{detail}</p>
        ) : null}
        <div>
          <Button
            size="sm"
            variant="secondary"
            disabled={disabled || rechecking}
            onClick={onRecheck}
          >
            {rechecking ? t("Checking…") : t("Retry")}
          </Button>
        </div>
      </div>
    );
  }

  if (status === "not_installed") {
    return (
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <SetupProgress step={1} onCancel={onCancel} disabled={disabled} />
        <div className="flex flex-col gap-2">
          <p className="text-sm font-medium text-foreground">
            {t("Install {name}", { name })}
          </p>
          <CommandRow command={command.install} />
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs text-muted-foreground">
              {t("Run this in Terminal, then re-check.")}
            </span>
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled || rechecking}
              onClick={onRecheck}
            >
              {rechecking ? t("Checking…") : t("Re-check")}
            </Button>
          </div>
        </div>
        <div
          className="flex flex-col gap-2 border-t border-border pt-3 opacity-50"
          aria-disabled="true"
        >
          <p className="text-sm font-medium text-foreground">
            {t("Sign in to {name}", { name })}
          </p>
        </div>
      </div>
    );
  }

  if (status === "unauthenticated") {
    return (
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <SetupProgress step={2} onCancel={onCancel} disabled={disabled} />
        <div className="flex items-center gap-1.5 text-sm font-medium text-success">
          <Check aria-hidden="true" className="size-4 shrink-0" />
          <span>
            {detail ? t("Installed · {detail}", { detail }) : t("Installed")}
          </span>
        </div>
        <div className="flex flex-col gap-2 border-t border-border pt-3">
          <p className="text-sm font-medium text-foreground">
            {t("Sign in to {name}", { name })}
          </p>
          {command.hint ? (
            <p className="text-xs text-muted-foreground">{t(command.hint)}</p>
          ) : null}
          <CommandRow command={command.login} />
          <div className="flex justify-end">
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled || rechecking}
              onClick={onRecheck}
            >
              {rechecking ? t("Checking…") : t("Re-check")}
            </Button>
          </div>
        </div>
      </div>
    );
  }

  if (status === "unknown") {
    return (
      <div className="flex flex-col gap-3 border-t border-border px-3 py-3">
        <div className="flex items-center justify-end">
          <Button
            size="sm"
            variant="ghost"
            disabled={disabled}
            onClick={onCancel}
          >
            {t("Cancel")}
          </Button>
        </div>
        <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
          <Spinner size="md" />
          {t("Checking…")}
        </span>
      </div>
    );
  }

  return null;
}

/**
 * First-run agent setup guide. It only detects provider health and shows
 * copyable terminal instructions; installation and sign-in stay outside Braid.
 */
export function AgentSetupPage({
  providers,
  initialProviderId,
  onComplete,
  onRefreshProviders,
  onScanAgentSessions,
  onAdoptAgentSession,
  onOpenImportedThread,
  onOpenHistoryThread,
  onCancel,
}: AgentSetupPageProps) {
  const t = useT();
  const [selectedProviderId, setSelectedProviderId] = useState<string | null>(
    null,
  );
  const [expandedProviderId, setExpandedProviderId] = useState<string | null>(
    null,
  );
  const [queue, setQueue] = useState<string[]>([]);
  const [rechecking, setRechecking] = useState(false);
  const [moreOpen, setMoreOpen] = useState(false);
  const [skipConfirmOpen, setSkipConfirmOpen] = useState(false);
  const initialFocusApplied = useRef(false);

  const allProviders = useMemo(() => providers ?? [], [providers]);
  const firstClassProviders = useMemo(
    () =>
      FIRST_CLASS_PROVIDER_ORDER.map((providerId) =>
        allProviders.find((provider) => provider.provider_id === providerId),
      ).filter(
        (provider): provider is ProviderSummary => provider !== undefined,
      ),
    [allProviders],
  );
  const otherProviders = useMemo(
    () =>
      allProviders.filter(
        (provider) => !isFirstClassProvider(provider.provider_id),
      ),
    [allProviders],
  );
  const orderedProviders = useMemo(
    () => [...firstClassProviders, ...otherProviders],
    [firstClassProviders, otherProviders],
  );

  const checkingProviders =
    providers === undefined ||
    allProviders.length === 0 ||
    allProviders.every((provider) => provider.health.status === "unknown");
  const readyProviders = useMemo(
    () =>
      orderedProviders.filter((provider) => provider.health.status === "ready"),
    [orderedProviders],
  );
  const readyCount = readyProviders.length;

  // A fresh ready provider claims the default when nothing usable is selected.
  useEffect(() => {
    setSelectedProviderId((current) => {
      if (
        current &&
        readyProviders.some((provider) => provider.provider_id === current)
      ) {
        return current;
      }
      return readyProviders[0]?.provider_id ?? null;
    });
  }, [readyProviders]);

  // A manual entry point expands the requested row once the catalog arrives.
  useEffect(() => {
    if (initialFocusApplied.current || !initialProviderId) {
      return;
    }
    const provider = providers?.find(
      (entry) => entry.provider_id === initialProviderId,
    );
    if (!provider) {
      return;
    }
    initialFocusApplied.current = true;
    if (provider.health.status === "ready") {
      setSelectedProviderId(initialProviderId);
    } else if (provider.health.status !== "unknown") {
      setExpandedProviderId(initialProviderId);
    }
  }, [initialProviderId, providers]);

  // Once the open provider becomes ready, close its panel and advance the
  // Set up all queue, skipping providers that already became ready.
  useEffect(() => {
    if (!expandedProviderId) {
      return;
    }
    const provider = providers?.find(
      (entry) => entry.provider_id === expandedProviderId,
    );
    if (provider?.health.status !== "ready") {
      return;
    }
    if (queue.length > 0) {
      const remaining = queue.filter((providerId) => {
        if (providerId === expandedProviderId) {
          return false;
        }
        const queued = providers?.find(
          (entry) => entry.provider_id === providerId,
        );
        return queued ? queued.health.status !== "ready" : false;
      });
      setQueue(remaining);
      setExpandedProviderId(remaining[0] ?? null);
    } else {
      setExpandedProviderId(null);
    }
  }, [providers, expandedProviderId, queue]);

  const recheck = async () => {
    if (rechecking) {
      return;
    }
    setRechecking(true);
    try {
      await onRefreshProviders();
    } catch {
      // The row keeps its last known health; Retry stays available.
    } finally {
      setRechecking(false);
    }
  };

  const openRow = (providerId: string) => {
    if (queue.length > 0) {
      return;
    }
    setExpandedProviderId((current) =>
      current === providerId ? null : providerId,
    );
  };

  const cancelRow = () => {
    setExpandedProviderId(null);
    setQueue([]);
  };

  const firstNeedingId =
    orderedProviders.find(
      (provider) =>
        provider.health.status !== "ready" &&
        provider.health.status !== "unknown",
    )?.provider_id ?? null;
  const setupCandidates = orderedProviders.filter(
    (provider) =>
      provider.health.status === "unauthenticated" ||
      provider.health.status === "not_installed" ||
      provider.health.status === "error",
  );

  const startSetUpAll = () => {
    if (setupCandidates.length === 0) {
      return;
    }
    const ids = setupCandidates.map((provider) => provider.provider_id);
    setQueue(ids);
    setExpandedProviderId(ids[0] ?? null);
  };

  const selectedReadyProvider =
    readyProviders.find(
      (provider) => provider.provider_id === selectedProviderId,
    ) ?? readyProviders[0];

  const handleStart = () => {
    const providerId = selectedReadyProvider?.provider_id;
    onComplete(providerId ? { providerId } : {});
  };

  const title = checkingProviders
    ? t("Checking this Mac…")
    : readyCount > 0
      ? t("You're set.")
      : t("Set up your agents.");
  const subtitle = checkingProviders
    ? null
    : readyCount > 0
      ? readyCount === 1
        ? t("1 agent ready.")
        : t("{count} agents ready.", { count: readyCount })
      : t("Install, sign in, then start.");

  const startLabel = selectedReadyProvider
    ? t("Start with {agent}", {
        agent: providerDisplayName(selectedReadyProvider),
      })
    : t("Start");

  return (
    <div
      className="fixed inset-0 z-30 overflow-y-auto bg-background text-foreground"
      data-testid="agent-setup-page"
    >
      <div className="mx-auto flex min-h-full w-full max-w-[780px] flex-col gap-8 px-6 py-10">
        <div className="flex flex-col gap-3">
          {onCancel ? (
            <div>
              <Button size="sm" variant="ghost" onClick={onCancel}>
                <ArrowLeft aria-hidden="true" className="size-3.5" />
                {t("Back")}
              </Button>
            </div>
          ) : null}
          <header className="flex flex-col gap-1">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">
              {title}
            </h1>
            {subtitle ? (
              <p className="text-sm text-muted-foreground">{subtitle}</p>
            ) : null}
          </header>
        </div>

        <section aria-label={t("Your agents")} className="flex flex-col gap-3">
          <div className="flex items-center justify-between gap-2">
            <h2 className="text-xs font-semibold tracking-wide text-muted-foreground uppercase">
              {t("Your agents")}
            </h2>
            {!checkingProviders && setupCandidates.length > 1 ? (
              <Button
                size="sm"
                variant="secondary"
                disabled={queue.length > 0}
                onClick={startSetUpAll}
              >
                {t("Set up all")}
              </Button>
            ) : null}
          </div>

          {checkingProviders ? (
            <div className="flex flex-col gap-3">
              <div className="flex justify-end">
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={rechecking}
                  onClick={() => void recheck()}
                >
                  {t("Check again")}
                </Button>
              </div>
              <SkeletonRows count={4} />
            </div>
          ) : (
            <>
              <ul className="flex flex-col gap-2">
                {firstClassProviders.map((provider) => {
                  const status = provider.health.status;
                  const isReady = status === "ready";
                  const isDefault =
                    isReady && selectedProviderId === provider.provider_id;
                  const isExpanded =
                    expandedProviderId === provider.provider_id;
                  const queueIndex = queue.indexOf(provider.provider_id);
                  const activeQueueId = queue[0] ?? null;
                  const isQueued =
                    queueIndex > 0 &&
                    activeQueueId !== provider.provider_id &&
                    (status === "unauthenticated" ||
                      status === "not_installed" ||
                      status === "error");
                  const isFirstNeeding =
                    !isQueued && firstNeedingId === provider.provider_id;
                  const name = providerDisplayName(provider);

                  return (
                    <li
                      key={provider.provider_id}
                      data-provider-id={provider.provider_id}
                      data-default={isDefault ? "true" : undefined}
                      className={cn(
                        "rounded-card border bg-surface transition-colors",
                        isDefault
                          ? "border-accent bg-accent/10"
                          : isExpanded
                            ? "border-accent"
                            : "border-border",
                        isReady && !isDefault
                          ? "hover:border-border-strong"
                          : "",
                      )}
                    >
                      <div className="flex items-start gap-3 px-3 py-3">
                        <button
                          type="button"
                          aria-disabled={
                            status === "unknown" || isQueued ? true : undefined
                          }
                          className={cn(
                            "flex min-w-0 flex-1 items-start gap-3 rounded-md text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                            (isReady && !isDefault) ||
                              (!isReady && status !== "unknown" && !isQueued)
                              ? "cursor-pointer"
                              : "cursor-default",
                          )}
                          onClick={() => {
                            if (isReady) {
                              if (!isDefault) {
                                setSelectedProviderId(provider.provider_id);
                              }
                              return;
                            }
                            if (status === "unknown" || isQueued) {
                              return;
                            }
                            openRow(provider.provider_id);
                          }}
                        >
                          <AgentLogo
                            providerId={provider.provider_id}
                            className="mt-0.5 size-6 shrink-0 text-foreground"
                          />
                          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                            <span className="flex flex-wrap items-center gap-2">
                              <span className="truncate text-sm font-medium text-foreground">
                                {name}
                              </span>
                              {isDefault ? (
                                <Badge tone="info">{t("Default")}</Badge>
                              ) : null}
                            </span>
                            {isQueued ? (
                              <span className="text-xs text-muted-foreground">
                                {status === "unauthenticated"
                                  ? t("Installed · up next")
                                  : t("Up next")}
                              </span>
                            ) : null}
                          </span>
                        </button>
                        <div className="ml-auto flex shrink-0 items-center gap-2">
                          {isReady ? (
                            <Badge tone="success" className="gap-1">
                              <Check
                                aria-hidden="true"
                                className="size-3"
                                strokeWidth={3}
                              />
                              {t("Ready")}
                            </Badge>
                          ) : null}
                          {isReady && !isDefault ? (
                            <Button
                              size="sm"
                              variant="secondary"
                              onClick={(event) => {
                                event.stopPropagation();
                                setSelectedProviderId(provider.provider_id);
                              }}
                            >
                              {t("Set as default")}
                            </Button>
                          ) : null}
                          {!isReady ? (
                            status === "unknown" ? (
                              <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                                <Spinner size="md" />
                                {t("Checking…")}
                              </span>
                            ) : (
                              <Button
                                size="sm"
                                variant={
                                  isFirstNeeding ? "default" : "secondary"
                                }
                                disabled={isQueued}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  openRow(provider.provider_id);
                                }}
                              >
                                {isQueued
                                  ? t("Queued")
                                  : t(providerSetupActionLabel(status))}
                              </Button>
                            )
                          ) : null}
                        </div>
                      </div>
                      {isExpanded && !isReady ? (
                        <div>
                          <ProviderSetupPanel
                            provider={provider}
                            rechecking={rechecking}
                            disabled={false}
                            onRecheck={() => void recheck()}
                            onCancel={cancelRow}
                          />
                        </div>
                      ) : null}
                    </li>
                  );
                })}
              </ul>

              <div className="rounded-card border border-border bg-surface">
                <button
                  type="button"
                  aria-expanded={moreOpen}
                  onClick={() => setMoreOpen((open) => !open)}
                  className="flex w-full items-center justify-between gap-2 rounded-card px-3 py-2 text-left text-xs font-medium text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
                >
                  <span>{t("Add more agents")}</span>
                  {moreOpen ? (
                    <ChevronDown aria-hidden="true" className="size-3.5" />
                  ) : (
                    <ChevronRight aria-hidden="true" className="size-3.5" />
                  )}
                </button>
                {moreOpen ? (
                  <div className="flex flex-col gap-2 border-t border-border px-3 py-3">
                    {otherProviders.length > 0 ? (
                      <ul className="flex flex-col gap-1.5">
                        {otherProviders.map((provider) => (
                          <li
                            key={provider.provider_id}
                            data-provider-id={provider.provider_id}
                            className="flex items-center gap-2 text-xs"
                          >
                            <AgentLogo
                              providerId={provider.provider_id}
                              className="size-4 shrink-0 text-foreground"
                            />
                            <span className="min-w-0 flex-1 truncate font-medium text-foreground">
                              {providerDisplayName(provider)}
                            </span>
                            <span className="shrink-0 text-muted-foreground">
                              {t(providerHealthLabel(provider.health.status))}
                            </span>
                            {provider.health.detail ? (
                              <span className="min-w-0 max-w-48 truncate text-muted-foreground">
                                {provider.health.detail}
                              </span>
                            ) : null}
                          </li>
                        ))}
                      </ul>
                    ) : null}
                    <p className="text-xs text-muted-foreground">
                      {t("More agents are managed in Settings → Providers.")}
                    </p>
                  </div>
                ) : null}
              </div>
            </>
          )}
        </section>

        {readyCount > 0 ? (
          <AgentHistoryPanel
            onScanAgentSessions={onScanAgentSessions}
            onAdoptAgentSession={onAdoptAgentSession}
            onOpenImportedThread={onOpenImportedThread}
            onOpenHistoryThread={onOpenHistoryThread}
          />
        ) : null}

        <footer className="mt-auto flex flex-col gap-3 border-t border-border pt-4 sm:flex-row sm:items-center sm:justify-between">
          {readyCount > 0 ? (
            <>
              <div className="min-w-0 flex-1" />
              <Button onClick={handleStart}>{startLabel}</Button>
            </>
          ) : (
            <>
              <p className="text-xs text-muted-foreground">
                {t("Projects · after your first agent is ready")}
              </p>
              <button
                type="button"
                onClick={() => setSkipConfirmOpen(true)}
                className="self-start text-xs font-medium text-muted-foreground underline underline-offset-2 transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus sm:self-auto"
              >
                {t("Start without an agent")}
              </button>
            </>
          )}
        </footer>
      </div>

      <Dialog
        open={skipConfirmOpen}
        onOpenChange={setSkipConfirmOpen}
        title={t("Start without an agent?")}
        description={t(
          "You can set up an agent later in Settings → Providers.",
        )}
      >
        <div className="flex justify-end gap-2">
          <Button
            size="sm"
            variant="secondary"
            onClick={() => setSkipConfirmOpen(false)}
          >
            {t("Stay on setup")}
          </Button>
          <Button
            size="sm"
            onClick={() => {
              setSkipConfirmOpen(false);
              onComplete({});
            }}
          >
            {t("Enter without an agent")}
          </Button>
        </div>
      </Dialog>
    </div>
  );
}
