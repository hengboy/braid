import {
  type BraidStoreApi,
  BrowserClient,
  type BrowserSessionStream,
  type BrowserStreamStatus,
  type BrowserWindowBounds,
  EMPTY_BROWSER_STATE,
} from "@braid/client-runtime";
import type {
  BrowserApproval,
  BrowserSession,
  HostToClient,
} from "@braid/protocol-ts";
import { AlertTriangle, Globe, LoaderCircle, RefreshCw } from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { getPlatform } from "@/platform";
import {
  BrowserApprovalCard,
  type BrowserApprovalDecision,
} from "./BrowserApprovalCard";
import { BrowserAuditDrawer } from "./BrowserAuditDrawer";
import { BrowserCanvas } from "./BrowserCanvas";
import { BrowserDownloadsDrawer } from "./BrowserDownloadsDrawer";
import {
  BrowserDelegateForm,
  BrowserSubagentStrip,
} from "./BrowserSubagentStrip";
import { type BrowserControlMode, BrowserToolbar } from "./BrowserToolbar";

export type BrowserPanelClient = {
  hostId: string;
  store: BraidStoreApi;
  baseUrl?: string;
  wsUrl?: string;
  token?: string;
};

export type BrowserPanelProps = {
  client: BrowserPanelClient;
  /** Optional prebuilt client (tests or embedding); otherwise derived from baseUrl. */
  browserClient?: BrowserClient | null;
  projectId?: string | null;
  projectName?: string;
  threadId?: string | null;
  /** Session tab the workbench asks to focus (e.g. a freshly delegated run). */
  focusSessionId?: string | null;
  /** Read-only desktop window bounds resolver, falling back to the platform adapter. */
  resolveMainWindowBounds?: () => Promise<BrowserWindowBounds | null>;
};

function errorMessage(error: unknown): string {
  return error instanceof Error && error.message
    ? error.message
    : "浏览器请求失败";
}

/**
 * Workbench browser surface: isolated Space/session orchestration, live
 * `/ws/browser/{session_id}` screencast stream, takeover lease controls,
 * sensitive-action approval cards, isolated downloads and audit drawers.
 */
export function BrowserPanel({
  client,
  browserClient,
  projectId = null,
  projectName,
  threadId = null,
  focusSessionId = null,
  resolveMainWindowBounds,
}: BrowserPanelProps) {
  const { hostId, store } = client;

  const browserState = useSyncExternalStore(
    store.subscribe,
    () => store.getState().hosts[hostId]?.browser ?? EMPTY_BROWSER_STATE,
    () => EMPTY_BROWSER_STATE,
  );

  const browser = useMemo(() => {
    if (browserClient !== undefined) {
      return browserClient;
    }
    if (!client.baseUrl) {
      return null;
    }
    return new BrowserClient({
      baseUrl: client.baseUrl,
      token: client.token,
      wsUrl: client.wsUrl,
    });
  }, [browserClient, client.baseUrl, client.token, client.wsUrl]);

  const addressInputRef = useRef<HTMLInputElement | null>(null);
  const streamRef = useRef<BrowserSessionStream | null>(null);

  const [bootAttempt, setBootAttempt] = useState(0);
  const [booting, setBooting] = useState(true);
  const [bootError, setBootError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [streamError, setStreamError] = useState<string | null>(null);
  const [streamStatus, setStreamStatus] =
    useState<BrowserStreamStatus>("connecting");
  const [stream, setStream] = useState<BrowserSessionStream | null>(null);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [controlBusy, setControlBusy] = useState(false);
  const [localHumanSessionId, setLocalHumanSessionId] = useState<string | null>(
    null,
  );
  const [runtimeBusy, setRuntimeBusy] = useState(false);
  const [downloadsOpen, setDownloadsOpen] = useState(false);
  const [auditOpen, setAuditOpen] = useState(false);
  const [approvalBusyId, setApprovalBusyId] = useState<string | null>(null);
  const [approvalError, setApprovalError] = useState<{
    id: string;
    message: string;
  } | null>(null);
  const [screencastActive, setScreencastActive] = useState(false);
  const [stepsOpenRunId, setStepsOpenRunId] = useState<string | null>(null);
  const [stepsLoadingRunId, setStepsLoadingRunId] = useState<string | null>(
    null,
  );
  const [delegateOpen, setDelegateOpen] = useState(false);
  const [stopBusy, setStopBusy] = useState(false);
  const [delegateBusy, setDelegateBusy] = useState(false);
  const [delegateError, setDelegateError] = useState<string | null>(null);

  const bootRef = useRef<{ key: string; promise: Promise<void> } | null>(null);
  const controlBusyRef = useRef(false);
  const stopBusyRef = useRef(false);
  const followupBusyRef = useRef(false);
  const delegateBusyRef = useRef(false);

  // Boot: inspect runtime, ensure the project-isolated space, reuse or open a
  // session tab and hydrate pending approvals.
  useEffect(() => {
    let active = true;
    setBootError(null);
    if (!browser) {
      setBooting(false);
      return;
    }
    setBooting(true);
    const runBoot = async () => {
      const runtime = await browser.getRuntimeStatus();
      store.setBrowserRuntimeStatus(hostId, runtime);
      if (runtime.status !== "ready") {
        return;
      }
      const spaces = await browser.listSpaces(projectId ?? undefined);
      let space =
        spaces.find(
          (item) => (item.project_id ?? null) === (projectId ?? null),
        ) ?? spaces[0];
      let nextSpaces = spaces;
      if (!space) {
        const request = {
          project_id: projectId ?? null,
          name: projectName?.trim() || "Browser",
          display_mode: "headful" as const,
        };
        space = projectId
          ? await browser.ensureProjectSpace(request)
          : await browser.createSpace(request);
        nextSpaces = [...spaces, space];
      }
      store.setBrowserSpaces(hostId, nextSpaces);
      const sessions = await browser.listSessions();
      store.setBrowserSessions(hostId, sessions);
      const spaceSessions = sessions.filter(
        (item) => item.space_id === space.space_id && item.status !== "closed",
      );
      if (spaceSessions.length === 0) {
        const opened = await browser.openSession({
          space_id: space.space_id,
          thread_id: threadId ?? null,
          url: "about:blank",
        });
        store.upsertBrowserSession(hostId, opened);
        setActiveSessionId(opened.session_id);
      } else {
        setActiveSessionId((current) =>
          current && spaceSessions.some((item) => item.session_id === current)
            ? current
            : (spaceSessions[0]?.session_id ?? current),
        );
      }
      try {
        const approvals = await browser.getApprovals();
        for (const approval of approvals) {
          store.setBrowserApproval(hostId, approval);
        }
      } catch {
        // Pending approval hydration is best-effort; live frames still arrive.
      }
    };
    const key = `${hostId}\u0000${projectId ?? ""}\u0000${
      browserClient !== undefined ? "injected" : "derived"
    }\u0000${bootAttempt}`;
    if (!bootRef.current || bootRef.current.key !== key) {
      bootRef.current = { key, promise: runBoot() };
    }
    const entry = bootRef.current;
    entry.promise
      .then(() => {
        if (active) {
          setBooting(false);
        }
      })
      .catch((error: unknown) => {
        if (active) {
          setBootError(errorMessage(error));
          setBooting(false);
        }
      });
    return () => {
      active = false;
    };
  }, [
    bootAttempt,
    browser,
    browserClient,
    hostId,
    projectId,
    projectName,
    store,
    threadId,
  ]);

  const activeSpace =
    browserState.spaces.find(
      (item) => (item.project_id ?? null) === (projectId ?? null),
    ) ?? null;

  const spaceSessions = useMemo(
    () =>
      browserState.sessions.filter(
        (session) =>
          session.space_id === activeSpace?.space_id &&
          session.status !== "closed",
      ),
    [activeSpace?.space_id, browserState.sessions],
  );

  const activeSession =
    spaceSessions.find((session) => session.session_id === activeSessionId) ??
    spaceSessions[0] ??
    null;
  const effectiveSessionId = activeSession?.session_id ?? null;

  useEffect(() => {
    if (
      spaceSessions.length > 0 &&
      (!activeSessionId ||
        !spaceSessions.some(
          (session) => session.session_id === activeSessionId,
        ))
    ) {
      setActiveSessionId(spaceSessions[0]?.session_id ?? null);
    }
  }, [activeSessionId, spaceSessions]);

  const focusSessionAvailable = Boolean(
    focusSessionId &&
      spaceSessions.some((session) => session.session_id === focusSessionId),
  );
  useEffect(() => {
    if (focusSessionId && focusSessionAvailable) {
      setActiveSessionId(focusSessionId);
    }
  }, [focusSessionAvailable, focusSessionId]);

  // Load the subagent runs for the current project/thread/tab scope. Failures
  // keep the last projection so a transient host error never blanks the strip.
  useEffect(() => {
    if (!browser) {
      return;
    }
    let active = true;
    const load = async () => {
      try {
        const runs = await browser.listSubagents(
          projectId
            ? { projectId }
            : threadId
              ? { threadId }
              : effectiveSessionId
                ? { sessionId: effectiveSessionId }
                : {},
        );
        if (active) {
          for (const run of runs) {
            store.upsertBrowserSubagent(hostId, run);
          }
        }
      } catch {
        // Keep the last subagent projection visible.
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [browser, effectiveSessionId, hostId, projectId, store, threadId]);

  const subagentRuns = useMemo(
    () => Object.values(browserState.subagentsById),
    [browserState.subagentsById],
  );

  const activeSubagentRun = useMemo(() => {
    const sorted = [...subagentRuns].sort(
      (left, right) => right.updated_at - left.updated_at,
    );
    if (effectiveSessionId) {
      const sessionRun = sorted.find(
        (run) => run.session_id === effectiveSessionId,
      );
      if (sessionRun) {
        return sessionRun;
      }
    }
    const relevant = sorted.filter((run) => {
      if (projectId) {
        return run.project_id === projectId;
      }
      if (threadId) {
        return run.thread_id === threadId;
      }
      if (effectiveSessionId) {
        return run.session_id === effectiveSessionId;
      }
      return true;
    });
    return relevant[0] ?? null;
  }, [effectiveSessionId, projectId, subagentRuns, threadId]);

  // After a managed runtime download reports ready, boot again to discover it.
  const runtimeStage = browserState.runtimeProgress?.runtime;
  useEffect(() => {
    if (
      runtimeStage === "ready" &&
      browserState.runtimeStatus &&
      browserState.runtimeStatus.status !== "ready"
    ) {
      bootRef.current = null;
      setBootAttempt((attempt) => attempt + 1);
    }
  }, [browserState.runtimeStatus, runtimeStage]);

  const handleHostMessage = useCallback(
    (message: HostToClient) => {
      switch (message.type) {
        case "subscribed":
          store.upsertBrowserSession(hostId, message.session);
          if (message.lease !== undefined) {
            store.setBrowserLease(
              hostId,
              message.session.session_id,
              message.lease ?? null,
            );
          }
          break;
        case "session_updated":
          store.upsertBrowserSession(hostId, message.session);
          break;
        case "lease_changed":
          store.setBrowserLease(
            hostId,
            message.session_id,
            message.lease ?? null,
          );
          setLocalHumanSessionId((current) =>
            current === message.session_id &&
            message.lease?.owner_kind !== "human"
              ? null
              : current,
          );
          break;
        case "approval_requested":
        case "approval_resolved":
          store.setBrowserApproval(hostId, message.approval);
          if (message.type === "approval_requested") {
            setApprovalError(null);
          }
          break;
        case "download_updated":
          store.upsertBrowserDownload(hostId, message.download);
          break;
        case "runtime_download_progress":
          store.setBrowserRuntimeProgress(hostId, message.progress);
          break;
        case "screencast_state":
          setScreencastActive(message.active);
          break;
        case "error":
          setStreamError(message.message);
          break;
        case "subagent_updated":
          store.upsertBrowserSubagent(hostId, message.run);
          break;
        case "subagent_step_recorded":
          store.upsertBrowserSubagentStep(hostId, message.run_id, message.step);
          break;
        default:
          break;
      }
    },
    [hostId, store],
  );

  // Connect the dedicated browser control stream for the active session.
  useEffect(() => {
    if (!browser || !effectiveSessionId) {
      streamRef.current = null;
      setStream(null);
      setStreamStatus("connecting");
      return;
    }
    setStreamError(null);
    const next = browser.connectSession(effectiveSessionId, {
      onMessage: handleHostMessage,
      onStatus: setStreamStatus,
      onError: (message) => setStreamError(message.message),
    });
    streamRef.current = next;
    setStream(next);
    setStreamStatus(next.getStatus());
    return () => {
      next.close();
      if (streamRef.current === next) {
        streamRef.current = null;
      }
      setStream((current) => (current === next ? null : current));
    };
  }, [browser, effectiveSessionId, handleHostMessage]);

  const refreshDownloads = useCallback(async () => {
    if (!browser || !effectiveSessionId) {
      return;
    }
    try {
      const rows = await browser.listDownloads(effectiveSessionId);
      store.setBrowserDownloads(hostId, effectiveSessionId, rows);
    } catch {
      // A download read failure leaves the last projection visible.
    }
  }, [browser, effectiveSessionId, hostId, store]);

  const refreshAudit = useCallback(async () => {
    if (!browser || !effectiveSessionId) {
      return;
    }
    try {
      const [actions, network] = await Promise.all([
        browser.listAudit(effectiveSessionId),
        browser.network(effectiveSessionId),
      ]);
      store.setBrowserAudit(hostId, effectiveSessionId, actions);
      store.setBrowserNetwork(hostId, effectiveSessionId, network);
    } catch {
      // Keep the last audit projection if the host cannot answer.
    }
  }, [browser, effectiveSessionId, hostId, store]);

  useEffect(() => {
    if (!effectiveSessionId) {
      return;
    }
    void refreshDownloads();
    void refreshAudit();
  }, [effectiveSessionId, refreshAudit, refreshDownloads]);

  useEffect(() => {
    if (downloadsOpen) {
      void refreshDownloads();
    }
  }, [downloadsOpen, refreshDownloads]);

  useEffect(() => {
    if (auditOpen) {
      void refreshAudit();
    }
  }, [auditOpen, refreshAudit]);

  const activeLease = effectiveSessionId
    ? (browserState.leasesBySessionId[effectiveSessionId] ?? null)
    : null;
  const activeLeaseHeld = activeLease?.status === "active";
  const controlMode: BrowserControlMode =
    activeLeaseHeld && activeLease.owner_kind === "human"
      ? "human"
      : localHumanSessionId === effectiveSessionId
        ? "human"
        : activeSession?.status === "waiting_human"
          ? "waiting_human"
          : activeLeaseHeld && activeLease.owner_kind === "agent"
            ? "agent"
            : "idle";

  const navigate = async (url: string) => {
    if (!browser || !activeSession) {
      return;
    }
    setLoading(true);
    setActionError(null);
    try {
      const response = await browser.navigate(activeSession.session_id, {
        url,
      });
      store.upsertBrowserSession(hostId, response.session);
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      setLoading(false);
    }
  };

  const navigateHistory = async (
    action: (sessionId: string) => Promise<{
      session: BrowserSession;
    }>,
  ) => {
    if (!browser || !activeSession) {
      return;
    }
    setLoading(true);
    setActionError(null);
    try {
      const response = await action(activeSession.session_id);
      store.upsertBrowserSession(hostId, response.session);
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      setLoading(false);
    }
  };

  const stopLoading = () => {
    if (!browser || !activeSession) {
      return;
    }
    setLoading(false);
    void browser.stop(activeSession.session_id).catch(() => {});
  };

  const takeControl = async (targetSessionId?: string) => {
    const sessionId = targetSessionId ?? activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    controlBusyRef.current = true;
    setControlBusy(true);
    setActionError(null);
    // Remove the Agent activity overlay immediately while the lease commits.
    setLocalHumanSessionId(sessionId);
    try {
      const response = await browser.takeover(sessionId);
      store.setBrowserLease(hostId, sessionId, response.lease ?? null);
      if (
        sessionId !== activeSession?.session_id &&
        spaceSessions.some((session) => session.session_id === sessionId)
      ) {
        setActiveSessionId(sessionId);
      }
    } catch (error) {
      setLocalHumanSessionId((current) =>
        current === sessionId ? null : current,
      );
      setActionError(errorMessage(error));
    } finally {
      controlBusyRef.current = false;
      setControlBusy(false);
    }
  };

  const returnControl = async () => {
    const sessionId = activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    controlBusyRef.current = true;
    setControlBusy(true);
    setActionError(null);
    try {
      const response = await browser.releaseControl(sessionId);
      store.setBrowserLease(hostId, sessionId, response.lease ?? null);
      setLocalHumanSessionId((current) =>
        current === sessionId ? null : current,
      );
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      controlBusyRef.current = false;
      setControlBusy(false);
    }
  };

  const resolveBounds =
    useCallback(async (): Promise<BrowserWindowBounds | null> => {
      try {
        if (resolveMainWindowBounds) {
          return await resolveMainWindowBounds();
        }
        const platform = await getPlatform();
        return (await platform.getMainWindowBounds?.()) ?? null;
      } catch {
        return null;
      }
    }, [resolveMainWindowBounds]);

  const openNativeWindow = async () => {
    const bounds = await resolveBounds();
    const currentStream = streamRef.current ?? stream;
    currentStream?.openNativeWindow(bounds);
  };

  const downloadRuntime = async () => {
    if (!browser) {
      return;
    }
    setRuntimeBusy(true);
    setActionError(null);
    try {
      const response = await browser.prepareRuntime({ force: false });
      store.setBrowserRuntimeStatus(hostId, response);
      if (response.progress) {
        store.setBrowserRuntimeProgress(hostId, response.progress);
      }
      if (response.status === "ready") {
        bootRef.current = null;
        setBootAttempt((attempt) => attempt + 1);
      }
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      setRuntimeBusy(false);
    }
  };

  const openNewTab = async () => {
    if (!browser || !activeSpace) {
      return;
    }
    setActionError(null);
    try {
      const opened = await browser.openSession({
        space_id: activeSpace.space_id,
        thread_id: threadId ?? null,
        url: "about:blank",
      });
      store.upsertBrowserSession(hostId, opened);
      setActiveSessionId(opened.session_id);
    } catch (error) {
      setActionError(errorMessage(error));
    }
  };

  const closeTab = async (sessionId: string) => {
    if (!browser) {
      return;
    }
    setActionError(null);
    try {
      await browser.closeSession(sessionId);
      store.removeBrowserSession(hostId, sessionId);
      const remaining = spaceSessions.filter(
        (session) => session.session_id !== sessionId,
      );
      if (activeSessionId === sessionId) {
        setActiveSessionId(remaining[0]?.session_id ?? null);
      }
      if (remaining.length === 0 && activeSpace) {
        const opened = await browser.openSession({
          space_id: activeSpace.space_id,
          thread_id: threadId ?? null,
          url: "about:blank",
        });
        store.upsertBrowserSession(hostId, opened);
        setActiveSessionId(opened.session_id);
      }
    } catch (error) {
      setActionError(errorMessage(error));
    }
  };

  const toggleSubagentSteps = async (runId: string) => {
    if (stepsOpenRunId === runId) {
      setStepsOpenRunId(null);
      return;
    }
    setStepsOpenRunId(runId);
    if (!browser) {
      return;
    }
    setStepsLoadingRunId(runId);
    setActionError(null);
    try {
      const detail = await browser.getSubagentDetail(runId);
      store.setBrowserSubagentDetail(hostId, detail.run, detail.steps);
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      setStepsLoadingRunId((current) => (current === runId ? null : current));
    }
  };

  const handleStopSubagent = async (runId: string) => {
    if (!browser || stopBusyRef.current) {
      return;
    }
    stopBusyRef.current = true;
    setStopBusy(true);
    setActionError(null);
    try {
      const updated = await browser.stopSubagent(runId);
      store.upsertBrowserSubagent(hostId, updated);
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      stopBusyRef.current = false;
      setStopBusy(false);
    }
  };

  const handleSendFollowup = async (runId: string, message: string) => {
    if (!browser) {
      const unavailable = "浏览器不可用，无法发送续跑指令";
      setActionError(unavailable);
      throw new Error(unavailable);
    }
    if (followupBusyRef.current) {
      throw new Error("续跑指令正在发送");
    }
    const trimmed = message.trim();
    if (!trimmed) {
      return;
    }
    followupBusyRef.current = true;
    setActionError(null);
    try {
      const updated = await browser.messageSubagent(runId, {
        message: trimmed,
        url: null,
      });
      store.upsertBrowserSubagent(hostId, updated);
    } catch (error) {
      const failure = errorMessage(error);
      setActionError(failure);
      throw error instanceof Error ? error : new Error(failure);
    } finally {
      followupBusyRef.current = false;
    }
  };

  const submitDelegate = async (input: {
    task: string;
    url: string | null;
  }) => {
    if (!browser) {
      const message = "浏览器不可用，无法启动隔离委派";
      setDelegateError(message);
      throw new Error(message);
    }
    if (delegateBusyRef.current) {
      throw new Error("隔离委派正在启动");
    }
    delegateBusyRef.current = true;
    setDelegateBusy(true);
    setDelegateError(null);
    try {
      const run = await browser.startSubagent({
        project_id: projectId ?? null,
        space_id: activeSpace?.space_id ?? null,
        thread_id: threadId ?? null,
        task: input.task,
        url: input.url ?? null,
      });
      store.upsertBrowserSubagent(hostId, run);
      try {
        const sessions = await browser.listSessions();
        store.setBrowserSessions(hostId, sessions);
      } catch {
        // Session refresh is best-effort; the run is already projected.
      }
      setActiveSessionId(run.session_id);
      setDelegateOpen(false);
      setDelegateError(null);
    } catch (error) {
      const message = errorMessage(error);
      setDelegateError(message);
      throw error instanceof Error ? error : new Error(message);
    } finally {
      delegateBusyRef.current = false;
      setDelegateBusy(false);
    }
  };

  const decideApproval = async (
    approval: BrowserApproval,
    decision: BrowserApprovalDecision,
  ) => {
    if (!browser) {
      return;
    }
    setApprovalBusyId(approval.approval_id);
    setApprovalError(null);
    try {
      const updated = await browser.respondApproval(approval.approval_id, {
        approved: decision !== "deny",
        decided_by: decision === "session" ? "human:session" : "human",
      });
      store.setBrowserApproval(hostId, updated);
    } catch (error) {
      setApprovalError({
        id: approval.approval_id,
        message: errorMessage(error),
      });
    } finally {
      setApprovalBusyId(null);
    }
  };

  const revealDownload = async (path: string) => {
    try {
      const platform = await getPlatform();
      await platform.revealInFileManager(path);
    } catch (error) {
      setActionError(errorMessage(error));
    }
  };

  const handleRootKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (
      (event.metaKey || event.ctrlKey) &&
      !event.altKey &&
      event.key.toLowerCase() === "l"
    ) {
      event.preventDefault();
      event.stopPropagation();
      addressInputRef.current?.focus();
      addressInputRef.current?.select();
    }
  };

  const downloads = effectiveSessionId
    ? (browserState.downloadsBySessionId[effectiveSessionId] ?? [])
    : [];
  const pendingApprovals = Object.values(browserState.approvalsById)
    .filter(
      (approval) =>
        approval.status === "pending" &&
        approval.session_id === effectiveSessionId,
    )
    .sort((left, right) => left.created_at - right.created_at);
  const runtime = browserState.runtimeStatus;
  const runtimeProgress =
    browserState.runtimeProgress ?? runtime?.progress ?? null;
  const runtimeReady = runtime?.status === "ready";
  const nativeWindowSupported =
    runtime?.capabilities.supports_native_browser_window ?? true;
  const auditNetwork = effectiveSessionId
    ? (browserState.networkBySessionId[effectiveSessionId] ?? null)
    : null;
  const auditActions = effectiveSessionId
    ? (browserState.auditBySessionId[effectiveSessionId] ?? [])
    : [];
  const visibleError = actionError ?? streamError;

  return (
    <section
      aria-label="Browser panel"
      className="flex h-full min-h-0 flex-col bg-surface/40"
      data-browser-panel=""
      data-browser-session-id={effectiveSessionId ?? ""}
      data-browser-control-mode={controlMode}
      data-screencast-active={screencastActive ? "true" : "false"}
      data-stream-status={streamStatus}
      onKeyDown={handleRootKeyDown}
    >
      {activeSpace && activeSession ? (
        <BrowserToolbar
          key={effectiveSessionId ?? "browser"}
          sessionUrl={activeSession.url}
          canGoBack={Boolean(activeSession)}
          canGoForward={Boolean(activeSession)}
          loading={loading}
          onBack={() =>
            void navigateHistory((id) => {
              if (!browser) {
                return Promise.reject(new Error("browser unavailable"));
              }
              return browser.back(id);
            })
          }
          onForward={() =>
            void navigateHistory((id) => {
              if (!browser) {
                return Promise.reject(new Error("browser unavailable"));
              }
              return browser.forward(id);
            })
          }
          onReload={() =>
            void navigateHistory((id) => {
              if (!browser) {
                return Promise.reject(new Error("browser unavailable"));
              }
              return browser.reload(id);
            })
          }
          onStop={stopLoading}
          onNavigate={(url) => void navigate(url)}
          addressInputRef={addressInputRef}
          spaceName={activeSpace.name || projectName || "Browser"}
          sessions={spaceSessions}
          activeSessionId={effectiveSessionId}
          onActivateSession={setActiveSessionId}
          onCloseSession={(sessionId) => void closeTab(sessionId)}
          onNewSession={() => void openNewTab()}
          controlMode={controlMode}
          controlBusy={controlBusy}
          onTakeControl={() => void takeControl()}
          onReturnControl={() => void returnControl()}
          nativeWindowSupported={nativeWindowSupported}
          onOpenNativeWindow={() => void openNativeWindow()}
          downloads={downloads}
          downloadsOpen={downloadsOpen}
          onToggleDownloads={() => setDownloadsOpen((open) => !open)}
          auditOpen={auditOpen}
          onToggleAudit={() => setAuditOpen((open) => !open)}
          delegateOpen={delegateOpen}
          onToggleDelegate={() => {
            setDelegateOpen((open) => !open);
            setDelegateError(null);
          }}
        />
      ) : null}

      {activeSubagentRun ? (
        <BrowserSubagentStrip
          key={activeSubagentRun.run_id}
          run={activeSubagentRun}
          steps={
            browserState.subagentStepsByRunId[activeSubagentRun.run_id] ?? []
          }
          stepsOpen={stepsOpenRunId === activeSubagentRun.run_id}
          stepsLoading={stepsLoadingRunId === activeSubagentRun.run_id}
          busy={controlBusy || stopBusy}
          onToggleSteps={() =>
            void toggleSubagentSteps(activeSubagentRun.run_id)
          }
          onTakeover={() => void takeControl(activeSubagentRun.session_id)}
          onStop={() => void handleStopSubagent(activeSubagentRun.run_id)}
          onSendFollowup={(message) =>
            handleSendFollowup(activeSubagentRun.run_id, message)
          }
        />
      ) : null}

      <BrowserDelegateForm
        open={delegateOpen}
        busy={delegateBusy}
        error={delegateError}
        onSubmit={submitDelegate}
        onCancel={() => {
          setDelegateOpen(false);
          setDelegateError(null);
        }}
      />

      {visibleError ? (
        <div
          role="alert"
          className="flex shrink-0 items-center gap-2 border-b border-danger/50 bg-danger-surface px-3 py-1.5 text-xs text-danger"
        >
          <AlertTriangle aria-hidden="true" className="size-3.5 shrink-0" />
          <span className="min-w-0 flex-1 break-words">{visibleError}</span>
          <button
            type="button"
            className="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium hover:bg-danger/15"
            onClick={() => {
              setActionError(null);
              setStreamError(null);
            }}
          >
            关闭
          </button>
        </div>
      ) : null}

      <div className="relative flex min-h-0 flex-1 flex-col">
        {!browser ? (
          <div className="flex flex-1 items-center justify-center p-6">
            <Card className="max-w-md">
              <CardHeader>
                <div className="flex items-center gap-2">
                  <span className="flex size-8 items-center justify-center rounded-lg bg-surface-muted text-muted-foreground">
                    <Globe aria-hidden="true" className="size-4" />
                  </span>
                  <CardTitle>浏览器不可用</CardTitle>
                </div>
              </CardHeader>
              <CardContent className="text-xs text-muted-foreground">
                当前宿主未提供浏览器连接地址，无法打开隔离浏览器工作台。
              </CardContent>
            </Card>
          </div>
        ) : bootError ? (
          <div className="flex flex-1 items-center justify-center p-6">
            <Card className="max-w-md border-danger/40">
              <CardHeader>
                <div className="flex items-center gap-2">
                  <span className="flex size-8 items-center justify-center rounded-lg bg-danger-surface text-danger">
                    <AlertTriangle aria-hidden="true" className="size-4" />
                  </span>
                  <CardTitle>浏览器工作台启动失败</CardTitle>
                </div>
              </CardHeader>
              <CardContent className="flex flex-col gap-2">
                <p role="alert" className="text-xs text-danger">
                  {bootError}
                </p>
                <div>
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => {
                      bootRef.current = null;
                      setBootAttempt((attempt) => attempt + 1);
                    }}
                  >
                    <RefreshCw aria-hidden="true" className="size-3.5" />
                    重试
                  </Button>
                </div>
              </CardContent>
            </Card>
          </div>
        ) : booting && !runtime ? (
          <div className="flex flex-1 items-center justify-center">
            <div className="flex items-center gap-2 rounded-full border border-border/70 bg-surface-raised/85 px-3 py-1.5 text-xs text-muted-foreground shadow-lg">
              <LoaderCircle
                aria-hidden="true"
                className="size-3.5 animate-spin text-accent"
              />
              正在准备隔离浏览器空间…
            </div>
          </div>
        ) : runtime && !runtimeReady && !activeSession ? (
          <BrowserCanvas
            stream={null}
            live={false}
            streamStatus={streamStatus}
            controlMode={controlMode}
            runtime={runtime}
            runtimeProgress={runtimeProgress}
            runtimeBusy={runtimeBusy}
            onDownloadRuntime={() => void downloadRuntime()}
            nativeWindowSupported={nativeWindowSupported}
            onOpenNativeWindow={() => void openNativeWindow()}
            onReturnControl={() => void returnControl()}
          />
        ) : (
          <>
            <BrowserCanvas
              stream={stream}
              live={Boolean(activeSession)}
              streamStatus={streamStatus}
              controlMode={controlMode}
              sessionStatus={activeSession?.status}
              runtime={runtime}
              runtimeProgress={runtimeProgress}
              runtimeBusy={runtimeBusy}
              onDownloadRuntime={() => void downloadRuntime()}
              nativeWindowSupported={nativeWindowSupported}
              onOpenNativeWindow={() => void openNativeWindow()}
              onReturnControl={() => void returnControl()}
              agentActivity={
                activeSession?.status === "active"
                  ? "Navigating…"
                  : "Agent 正在操作…"
              }
              error={null}
            />
            {pendingApprovals.length > 0 ? (
              <div className="pointer-events-none absolute inset-x-3 bottom-3 z-20 mx-auto flex max-h-[72%] max-w-md flex-col gap-2 overflow-y-auto">
                {pendingApprovals.map((approval) => (
                  <div
                    key={approval.approval_id}
                    className="pointer-events-auto"
                  >
                    <BrowserApprovalCard
                      approval={approval}
                      busy={approvalBusyId === approval.approval_id}
                      error={
                        approvalError?.id === approval.approval_id
                          ? approvalError.message
                          : null
                      }
                      onDecide={(decision) =>
                        void decideApproval(approval, decision)
                      }
                    />
                  </div>
                ))}
              </div>
            ) : null}
          </>
        )}

        <BrowserDownloadsDrawer
          open={downloadsOpen}
          onClose={() => setDownloadsOpen(false)}
          downloads={downloads}
          onRefresh={() => void refreshDownloads()}
          onReveal={(path) => void revealDownload(path)}
        />
        <BrowserAuditDrawer
          open={auditOpen}
          onClose={() => setAuditOpen(false)}
          network={auditNetwork}
          actions={auditActions}
          onRefresh={() => void refreshAudit()}
        />
      </div>
    </section>
  );
}
