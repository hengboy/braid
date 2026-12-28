import {
  type BraidStoreApi,
  BrowserClient,
  type BrowserSessionStream,
  type BrowserStreamStatus,
  type BrowserWindowBounds,
  EMPTY_BROWSER_STATE,
} from "@braid/client-runtime";
import type {
  AllowLocalServerRequest,
  AttachmentInfo,
  BrowserApproval,
  BrowserDownload,
  BrowserGrabPayload,
  BrowserHandoff,
  BrowserHandoffResponse,
  BrowserLeaseResponse,
  BrowserLocalServerEntry,
  BrowserNavigationError,
  BrowserPromptRespondRequest,
  BrowserSession,
  BrowserSpace,
  BrowserSubagentRun,
  BrowserUploadStagedFile,
  BrowserVisitEntry,
  HostToClient,
} from "@braid/protocol-ts";
import {
  AlertTriangle,
  ExternalLink,
  Globe,
  Moon,
  RefreshCw,
} from "lucide-react";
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
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { Spinner } from "@/components/ui/spinner";
import type { ComposerAnnotation } from "@/lib/composer-annotations";
import {
  requestComposerAnnotationUpdate,
  requestComposerInsert,
} from "@/lib/composer-insert";
import { useT } from "@/lib/i18n";
import { isBlankBrowserUrl } from "@/lib/url";
import { cn } from "@/lib/utils";
import { getPlatform, platformMode } from "@/platform";
import {
  type BrowserAnnotation,
  loadBrowserAnnotations,
  MAX_BROWSER_ANNOTATIONS,
  removeBrowserAnnotation,
  saveBrowserAnnotations,
} from "./annotate/annotations/annotation-model";
import type { BrowserPageAnnotationSelection } from "./annotate/annotations/BrowserPageAnnotationOverlay";
import {
  attachGrabAnnotationToComposer,
  attachGrabContextToComposer,
} from "./annotate/grab/grab-context";
import {
  type BrowserGrabHoverStore,
  createBrowserGrabHoverStore,
} from "./annotate/grab/grab-hover-store";
import {
  BrowserApprovalCard,
  type BrowserApprovalDecision,
} from "./BrowserApprovalCard";
import { BrowserAuditDrawer } from "./BrowserAuditDrawer";
import { BrowserCanvas } from "./BrowserCanvas";
import { BrowserDownloadsDrawer } from "./BrowserDownloadsDrawer";
import { BrowserScreenshotSheet } from "./BrowserScreenshotSheet";
import { BrowserStartPage } from "./BrowserStartPage";
import {
  type BrowserAiMode,
  type BrowserControlMode,
  type BrowserFindResult,
  BrowserToolbar,
  browserSessionLabel,
  ZOOM_PRESETS,
} from "./BrowserToolbar";
import {
  BrowserContextMenu,
  type BrowserContextMenuPosition,
} from "./context-menu/BrowserContextMenu";
import { DesktopBrowserSurface } from "./DesktopBrowserSurface";
import {
  BrowserDevToolsDock,
  type BrowserDevToolsDockPosition,
  type BrowserDevToolsTab,
} from "./devtools/BrowserDevToolsDock";
import { BrowserDownloadShelf } from "./downloads/BrowserDownloadShelf";
import { BrowserErrorOverlay } from "./errors/BrowserErrorOverlay";
import {
  type HumanSessionCandidate,
  pickHumanBrowserSession,
} from "./human-session";
import { BrowserPolicyDrawer } from "./policy/BrowserPolicyDrawer";
import { BrowserPagePromptDialog } from "./prompts/BrowserPagePromptDialog";
import {
  extractBrowserHostname,
  formatViewportDimensions,
  getSiteDisplayPrefs,
  getViewportPreset,
  type SiteAppearanceMode,
  toViewportRequest,
  updateSiteDisplayPrefs,
  type ViewportPresetId,
} from "./viewport/viewport-presets";

export type BrowserPanelClient = {
  hostId: string;
  store: BraidStoreApi;
  baseUrl?: string;
  wsUrl?: string;
  token?: string;
};

/** One pending workbench request to open a URL in the built-in browser. */
export type BrowserOpenUrlRequest = {
  id: number;
  url: string;
  tabId?: string;
  editAnnotation?: { threadId: string; annotation: ComposerAnnotation };
};

export type BrowserPanelProps = {
  client: BrowserPanelClient;
  /** Optional prebuilt client (tests or embedding); otherwise derived from baseUrl. */
  browserClient?: BrowserClient | null;
  /** Host the page as a native Electron <webview> guest on the local desktop. */
  nativeBrowserSurface?: boolean;
  projectId?: string | null;
  projectName?: string;
  threadId?: string | null;
  /**
   * Dynamic workbench binding. `undefined` keeps the legacy auto-select
   * behavior, `null` marks a pending tab that creates or resolves a session,
   * and a string binds the panel to exactly that session id.
   */
  sessionId?: string | null;
  /** Called when this panel created/replaced its bound session or resolved a pending link session. */
  onSessionResolved?: (session: BrowserSession) => void;
  /** Switches the workbench to another browser session instead of selecting it in-panel. */
  onSwitchSession?: (sessionId: string) => void;
  /** Legacy session tab the workbench asks to focus (standalone embedding). */
  focusSessionId?: string | null;
  /** Read-only desktop window bounds resolver, falling back to the platform adapter. */
  resolveMainWindowBounds?: () => Promise<BrowserWindowBounds | null>;
  /** Pending request to open one URL in the human browser session. */
  openUrlRequest?: BrowserOpenUrlRequest | null;
  /** Called once when `openUrlRequest` has been consumed. */
  onOpenUrlHandled?: (requestId: number) => void;
  /** Reports the active page title for the workbench tab label. */
  onTitleChange?: (title: string) => void;
  /** Reports the active page favicon for the workbench tab; null clears it. */
  onFaviconChange?: (faviconUrl: string | null) => void;
  /** Reports the active browser session id, so a remount restores it. */
  onActiveSessionChange?: (sessionId: string | null) => void;
  /** Whether this persistently mounted browser tab is currently visible. */
  visible?: boolean;
  /** Uploads one browser-captured file as a thread attachment. */
  onUploadAttachment?: (
    threadId: string,
    file: File,
  ) => Promise<AttachmentInfo>;
};

function errorMessage(
  error: unknown,
  fallback = "Browser request failed",
): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function isActiveHandoff(handoff: BrowserHandoff | null | undefined): boolean {
  return (
    handoff?.status === "waiting" || handoff?.status === "human_processing"
  );
}

function isHttpUrl(url: string | null | undefined): boolean {
  return /^https?:\/\//i.test((url ?? "").trim());
}

function readBlobAsDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    if (typeof FileReader === "undefined") {
      reject(new Error("FileReader is unavailable"));
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        resolve(reader.result);
      } else {
        reject(new Error("Could not read screenshot blob"));
      }
    };
    reader.onerror = () => reject(new Error("Could not read screenshot blob"));
    reader.readAsDataURL(blob);
  });
}

type SessionHistoryCache = {
  canGoBack: boolean;
  canGoForward: boolean;
  zoomPercent: number;
};

const MAX_CONSUMED_REQUEST_IDS = 64;
const FEEDBACK_BADGE_TTL_MS = 1400;

const DEFAULT_HISTORY: SessionHistoryCache = {
  canGoBack: false,
  canGoForward: false,
  zoomPercent: 100,
};

/**
 * Workbench browser surface: isolated Space/session orchestration, live
 * `/ws/browser/{session_id}` screencast stream, takeover lease controls,
 * sensitive-action approval cards, isolated downloads and audit drawers.
 */
export function BrowserPanel({
  client,
  browserClient,
  nativeBrowserSurface = false,
  projectId = null,
  projectName,
  threadId = null,
  sessionId,
  onSessionResolved,
  onSwitchSession,
  focusSessionId = null,
  resolveMainWindowBounds,
  openUrlRequest = null,
  onOpenUrlHandled,
  onTitleChange,
  onFaviconChange,
  onActiveSessionChange,
  visible = true,
  onUploadAttachment,
}: BrowserPanelProps) {
  const { hostId, store } = client;
  const t = useT();
  const boundMode = sessionId !== undefined;
  const desktopNativeSurface = nativeBrowserSurface;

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
  const [handoffActionError, setHandoffActionError] = useState<string | null>(
    null,
  );
  const [localHumanSessionId, setLocalHumanSessionId] = useState<string | null>(
    null,
  );
  const [runtimeBusy, setRuntimeBusy] = useState(false);
  const [downloadsOpen, setDownloadsOpen] = useState(false);
  const [auditOpen, setAuditOpen] = useState(false);
  const [devtoolsOpen, setDevtoolsOpen] = useState(false);
  const [devtoolsTab, setDevtoolsTab] = useState<BrowserDevToolsTab>("console");
  const [devtoolsPosition, setDevtoolsPosition] =
    useState<BrowserDevToolsDockPosition>("bottom");
  const [devtoolsRatio, setDevtoolsRatio] = useState(40);
  const [inspectedElement, setInspectedElement] =
    useState<BrowserGrabPayload | null>(null);
  const [policyOpen, setPolicyOpen] = useState(false);
  const [restoringMemorySessionId, setRestoringMemorySessionId] = useState<
    string | null
  >(null);
  const [approvalBusyId, setApprovalBusyId] = useState<string | null>(null);
  const [approvalError, setApprovalError] = useState<{
    id: string;
    message: string;
  } | null>(null);
  const [screencastActive, setScreencastActive] = useState(false);
  const [linkOpening, setLinkOpening] = useState<string | null>(null);
  const [linkOpenError, setLinkOpenError] = useState<{
    url: string;
    message: string;
  } | null>(null);
  const [linkExternalError, setLinkExternalError] = useState<string | null>(
    null,
  );
  const [historyBySessionId, setHistoryBySessionId] = useState<
    Record<string, SessionHistoryCache>
  >({});
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState("");
  const [findResult, setFindResult] = useState<BrowserFindResult | null>(null);
  const [findFocusSignal, setFindFocusSignal] = useState(0);
  const [navigationErrorsBySessionId, setNavigationErrorsBySessionId] =
    useState<Record<string, BrowserNavigationError | null>>({});
  const [
    dismissedErrorOccurredAtBySessionId,
    setDismissedErrorOccurredAtBySessionId,
  ] = useState<Record<string, number>>({});
  const [certTrustBusy, setCertTrustBusy] = useState(false);
  const [certTrustError, setCertTrustError] = useState<string | null>(null);
  const [viewportPresetBySessionId, setViewportPresetBySessionId] = useState<
    Record<string, ViewportPresetId>
  >({});
  const [fitWidth, setFitWidth] = useState(false);
  const [appearance, setAppearance] = useState<SiteAppearanceMode>("system");
  const [feedbackBadge, setFeedbackBadge] = useState<{
    id: number;
    text: string;
  } | null>(null);
  const [contextMenu, setContextMenu] =
    useState<BrowserContextMenuPosition | null>(null);
  const [contextMenuPagePoint, setContextMenuPagePoint] = useState<{
    x: number;
    y: number;
  } | null>(null);
  const [shelfDismissed, setShelfDismissed] = useState(false);
  const [liveDownloadIds, setLiveDownloadIds] = useState<string[]>([]);
  const [dismissedDownloadAtById, setDismissedDownloadAtById] = useState<
    Record<string, number>
  >({});
  const [cancellingDownloadIds, setCancellingDownloadIds] = useState<string[]>(
    [],
  );
  const [stagedUploadsBySessionId, setStagedUploadsBySessionId] = useState<
    Record<string, BrowserUploadStagedFile[]>
  >({});
  const [uploadStagingBusy, setUploadStagingBusy] = useState(false);
  const [uploadStagingError, setUploadStagingError] = useState<string | null>(
    null,
  );
  const [interactMode, setInteractModeState] = useState<BrowserAiMode | null>(
    null,
  );
  const [annotationSelection, setAnnotationSelection] =
    useState<BrowserPageAnnotationSelection | null>(null);
  const [annotationEditTarget, setAnnotationEditTarget] = useState<{
    threadId: string;
    annotation: ComposerAnnotation;
  } | null>(null);
  const [annotations, setAnnotations] = useState<BrowserAnnotation[]>([]);
  const [screenshotBusy, setScreenshotBusy] = useState(false);
  const [screenshotActionBusy, setScreenshotActionBusy] = useState(false);
  const [screenshotSheet, setScreenshotSheet] = useState<{
    blob: Blob;
    url: string | null;
    width: number;
    height: number;
    sha: string;
    fileName: string;
  } | null>(null);

  const bootRef = useRef<{ key: string; promise: Promise<void> } | null>(null);
  const feedbackTimerRef = useRef<number | null>(null);
  const feedbackSeqRef = useRef(0);
  const lastAppliedSiteKeyRef = useRef<string | null>(null);
  const lastAppliedAppearanceRef = useRef<Record<string, SiteAppearanceMode>>(
    {},
  );
  const lastAppliedSavedZoomRef = useRef<Record<string, number | undefined>>(
    {},
  );
  const historySeqRef = useRef<Record<string, number>>({});
  const findSeqRef = useRef(0);
  const previousFindSessionRef = useRef<string | null>(null);
  const controlBusyRef = useRef(false);
  const mountedRef = useRef(true);
  const consumedRequestIdsRef = useRef<Set<number>>(new Set());
  const linkOpenChainRef = useRef<Promise<void>>(Promise.resolve());
  const linkOpenSequenceRef = useRef(0);
  const linkOpsPendingRef = useRef(0);
  const openUrlInHumanSessionRef = useRef<(url: string) => Promise<void>>(
    async () => {},
  );
  const openUrlRequestRef = useRef<BrowserOpenUrlRequest | null>(null);
  const onOpenUrlHandledRef = useRef<((requestId: number) => void) | undefined>(
    undefined,
  );
  const onTitleChangeRef = useRef<((title: string) => void) | undefined>(
    undefined,
  );
  const onFaviconChangeRef = useRef<
    ((faviconUrl: string | null) => void) | undefined
  >(undefined);
  const onActiveSessionChangeRef = useRef<
    ((sessionId: string | null) => void) | undefined
  >(undefined);
  const onSessionResolvedRef = useRef<
    ((session: BrowserSession) => void) | undefined
  >(undefined);
  const activeSessionIdRef = useRef<string | null>(null);
  const focusSessionIdRef = useRef<string | null>(null);
  const appliedFocusSessionIdRef = useRef<string | null>(null);
  const lastReportedActiveSessionRef = useRef<string | null | undefined>(
    undefined,
  );
  const interactModeRef = useRef<BrowserAiMode | null>(null);
  const annotationSelectionRef = useRef<BrowserPageAnnotationSelection | null>(
    null,
  );
  const annotationsRef = useRef<BrowserAnnotation[]>([]);
  const canvasViewportRef = useRef({ width: 1280, height: 720 });
  const grabHoverStoreRef = useRef<BrowserGrabHoverStore | null>(null);
  if (!grabHoverStoreRef.current) {
    grabHoverStoreRef.current = createBrowserGrabHoverStore();
  }
  const grabHoverStore = grabHoverStoreRef.current;
  const grabHoverSeqRef = useRef(0);
  const grabHoverInFlightRef = useRef(false);
  const grabHoverPendingRef = useRef<{
    x: number;
    y: number;
    sessionId: string;
    sequence: number;
  } | null>(null);
  const browserRef = useRef(browser);
  const effectiveSessionIdRef = useRef<string | null>(null);
  const selectionScreenshotSeqRef = useRef(0);
  const selectionScreenshotRequestRef = useRef<Promise<Blob> | null>(null);
  const selectionScreenshotBlobRef = useRef<Blob | null>(null);
  const screenshotSheetUrlRef = useRef<string | null>(null);

  openUrlRequestRef.current = openUrlRequest ?? null;
  onOpenUrlHandledRef.current = onOpenUrlHandled;
  onTitleChangeRef.current = onTitleChange;
  onFaviconChangeRef.current = onFaviconChange;
  onActiveSessionChangeRef.current = onActiveSessionChange;
  onSessionResolvedRef.current = onSessionResolved;
  activeSessionIdRef.current = activeSessionId;
  focusSessionIdRef.current = focusSessionId;
  interactModeRef.current = interactMode;
  annotationSelectionRef.current = annotationSelection;
  annotationsRef.current = annotations;
  browserRef.current = browser;

  const pendingOpenRequest =
    openUrlRequest && !consumedRequestIdsRef.current.has(openUrlRequest.id)
      ? openUrlRequest
      : null;
  const linkFlowGuardingSelection =
    pendingOpenRequest !== null ||
    linkOpening !== null ||
    linkOpsPendingRef.current > 0 ||
    linkOpenError !== null;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
        feedbackTimerRef.current = null;
      }
      const objectUrl = screenshotSheetUrlRef.current;
      screenshotSheetUrlRef.current = null;
      if (
        objectUrl &&
        typeof URL !== "undefined" &&
        typeof URL.revokeObjectURL === "function"
      ) {
        URL.revokeObjectURL(objectUrl);
      }
    };
  }, []);

  const showFeedback = useCallback((text: string) => {
    if (feedbackTimerRef.current !== null) {
      window.clearTimeout(feedbackTimerRef.current);
      feedbackTimerRef.current = null;
    }
    const id = ++feedbackSeqRef.current;
    setFeedbackBadge({ id, text });
    feedbackTimerRef.current = window.setTimeout(() => {
      feedbackTimerRef.current = null;
      if (mountedRef.current) {
        setFeedbackBadge((current) => (current?.id === id ? null : current));
      }
    }, FEEDBACK_BADGE_TTL_MS);
  }, []);

  const reportActiveSession = useCallback(
    (sessionId: string | null, force = false) => {
      if (!force && lastReportedActiveSessionRef.current === sessionId) {
        return;
      }
      lastReportedActiveSessionRef.current = sessionId;
      onActiveSessionChangeRef.current?.(sessionId);
    },
    [],
  );

  const clearLinkErrors = useCallback(() => {
    setLinkOpenError(null);
    setLinkExternalError(null);
  }, []);

  const selectSession = useCallback(
    (sessionId: string | null) => {
      setActiveSessionId(sessionId);
      setCertTrustError(null);
      reportActiveSession(sessionId);
    },
    [reportActiveSession],
  );

  const applyNavigationResponse = useCallback(
    (
      sessionId: string,
      response: {
        session: BrowserSession;
        navigation_error?: BrowserNavigationError | null;
      },
    ) => {
      store.upsertBrowserSession(hostId, response.session);
      const nextError =
        response.navigation_error ?? response.session.last_error ?? null;
      setNavigationErrorsBySessionId((current) => ({
        ...current,
        [sessionId]: nextError,
      }));
      setCertTrustError(null);
      if (nextError) {
        setDismissedErrorOccurredAtBySessionId((current) => {
          if (!(sessionId in current)) {
            return current;
          }
          const { [sessionId]: _removed, ...rest } = current;
          return rest;
        });
      }
    },
    [hostId, store],
  );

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
      let storedSpaces = spaces;
      if (!space) {
        const request = {
          project_id: projectId ?? null,
          name: projectName?.trim() || "Browser",
          display_mode: "headless" as const,
        };
        const ensured = projectId
          ? await browser.ensureProjectSpace(request)
          : await browser.createSpace(request);
        storedSpaces = spaces.some((item) => item.space_id === ensured.space_id)
          ? spaces.map((item) =>
              item.space_id === ensured.space_id ? ensured : item,
            )
          : [...spaces, ensured];
        space = ensured;
      }
      store.setBrowserSpaces(hostId, storedSpaces);
      const sessions = await browser.listSessions();
      store.setBrowserSessions(hostId, sessions);
      const liveSpaceSessions = sessions.filter(
        (item) => item.space_id === space.space_id && item.status !== "closed",
      );
      const threadScopedSessions = liveSpaceSessions.filter(
        (item) => (item.thread_id ?? null) === (threadId ?? null),
      );
      const rawLinkRequest = openUrlRequestRef.current;
      const pendingLinkRequest =
        rawLinkRequest && !consumedRequestIdsRef.current.has(rawLinkRequest.id)
          ? rawLinkRequest
          : null;
      const focusId = focusSessionIdRef.current;
      const focusedSession = focusId
        ? liveSpaceSessions.find((item) => item.session_id === focusId)
        : undefined;
      const focusedOutsideThread =
        focusedSession !== undefined &&
        (focusedSession.thread_id ?? null) !== (threadId ?? null);
      if (boundMode) {
        if (sessionId === null) {
          if (pendingLinkRequest) {
            // The pending link flow picks, reuses or creates the human session.
          } else {
            const opened = await browser.openSession({
              space_id: space.space_id,
              thread_id: threadId ?? null,
              url: "about:blank",
            });
            if (!active) {
              void browser.closeSession(opened.session_id).catch(() => {});
              return;
            }
            store.upsertBrowserSession(hostId, opened);
            if (active) {
              selectSession(opened.session_id);
              onSessionResolvedRef.current?.(opened);
            }
          }
        } else {
          const boundSession =
            typeof sessionId === "string"
              ? liveSpaceSessions.find(
                  (item) =>
                    item.session_id === sessionId && item.status !== "crashed",
                )
              : undefined;
          if (boundSession) {
            if (active) {
              selectSession(boundSession.session_id);
            }
          } else {
            const opened = await browser.openSession({
              space_id: space.space_id,
              thread_id: threadId ?? null,
              url: "about:blank",
            });
            if (!active) {
              void browser.closeSession(opened.session_id).catch(() => {});
              return;
            }
            store.upsertBrowserSession(hostId, opened);
            if (active) {
              selectSession(opened.session_id);
              onSessionResolvedRef.current?.(opened);
            }
          }
        }
      } else if (pendingLinkRequest) {
        // A pending link request chooses or creates the human session; keep
        // boot from opening an extra about:blank tab or auto-selecting one.
      } else if (focusedOutsideThread && focusedSession) {
        appliedFocusSessionIdRef.current = focusedSession.session_id;
        if (active) {
          selectSession(focusedSession.session_id);
        }
      } else if (threadScopedSessions.length === 0) {
        const opened = await browser.openSession({
          space_id: space.space_id,
          thread_id: threadId ?? null,
          url: "about:blank",
        });
        store.upsertBrowserSession(hostId, opened);
        if (active) {
          selectSession(opened.session_id);
        }
      } else {
        const focusedSessionId =
          focusedSession &&
          threadScopedSessions.some(
            (item) => item.session_id === focusedSession.session_id,
          )
            ? focusedSession.session_id
            : null;
        const activeSessionInScope =
          activeSessionIdRef.current &&
          threadScopedSessions.some(
            (item) => item.session_id === activeSessionIdRef.current,
          )
            ? activeSessionIdRef.current
            : null;
        const nextSessionId =
          activeSessionInScope ??
          focusedSessionId ??
          threadScopedSessions[0]?.session_id ??
          activeSessionIdRef.current;
        if (focusedSessionId) {
          appliedFocusSessionIdRef.current = focusedSessionId;
        }
        if (active) {
          selectSession(nextSessionId);
        }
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
    const bindingKey =
      sessionId === undefined
        ? "auto"
        : sessionId === null
          ? "pending"
          : sessionId;
    const key = `${hostId}\u0000${projectId ?? ""}\u0000${
      browserClient !== undefined ? "injected" : "derived"
    }\u0000${bindingKey}\u0000${bootAttempt}`;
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
    boundMode,
    browser,
    browserClient,
    hostId,
    projectId,
    projectName,
    selectSession,
    sessionId,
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

  const threadSessions = useMemo(
    () =>
      spaceSessions.filter(
        (session) => (session.thread_id ?? null) === (threadId ?? null),
      ),
    [spaceSessions, threadId],
  );

  const focusSessionOutsideThread = Boolean(
    focusSessionId &&
      spaceSessions.some(
        (session) =>
          session.session_id === focusSessionId &&
          (session.thread_id ?? null) !== (threadId ?? null),
      ),
  );
  const activeSessionOutsideThread = Boolean(
    activeSessionId &&
      spaceSessions.some(
        (session) =>
          session.session_id === activeSessionId &&
          (session.thread_id ?? null) !== (threadId ?? null),
      ),
  );
  const visibleSessions =
    focusSessionOutsideThread || activeSessionOutsideThread
      ? spaceSessions
      : threadSessions;

  const agentSessionIds = useMemo(() => {
    const ids = new Set<string>();
    for (const run of Object.values(browserState.subagentsById)) {
      ids.add(run.session_id);
    }
    for (const [sessionId, lease] of Object.entries(
      browserState.leasesBySessionId,
    )) {
      if (lease && lease.status === "active" && lease.owner_kind === "agent") {
        ids.add(sessionId);
      }
    }
    return ids;
  }, [browserState.leasesBySessionId, browserState.subagentsById]);

  const switchableSessions = useMemo(
    () =>
      spaceSessions.filter(
        (session) =>
          (session.thread_id ?? null) === (threadId ?? null) &&
          !agentSessionIds.has(session.session_id),
      ),
    [agentSessionIds, spaceSessions, threadId],
  );

  const activeSession = boundMode
    ? activeSessionId
      ? (spaceSessions.find(
          (session) => session.session_id === activeSessionId,
        ) ?? null)
      : null
    : (visibleSessions.find(
        (session) => session.session_id === activeSessionId,
      ) ??
      (linkFlowGuardingSelection
        ? null
        : (visibleSessions.find(
            (session) => session.session_id === focusSessionId,
          ) ??
          visibleSessions[0] ??
          null)));
  const effectiveSessionId = activeSession?.session_id ?? null;
  effectiveSessionIdRef.current = effectiveSessionId;
  const targetThreadId = threadId ?? activeSession?.thread_id ?? null;
  const activePageUrl = activeSession?.url ?? "";

  useEffect(() => {
    setHandoffActionError(null);
  }, [effectiveSessionId]);

  // Hydrate subagent-owned sessions quietly so quick-link filtering and
  // agent ownership stay accurate after a fresh mount (the status UI is gone,
  // but backend browser subagent runs still own their exclusive sessions).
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
        // Subagent projection is best-effort; leases still gate ownership.
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [browser, effectiveSessionId, hostId, projectId, store, threadId]);

  useEffect(() => {
    const loaded = loadBrowserAnnotations(activePageUrl);
    annotationsRef.current = loaded;
    setAnnotations(loaded);
    selectionScreenshotSeqRef.current += 1;
    selectionScreenshotRequestRef.current = null;
    selectionScreenshotBlobRef.current = null;
    annotationSelectionRef.current = null;
    setAnnotationSelection(null);
  }, [activePageUrl]);

  useEffect(() => {
    grabHoverSeqRef.current += 1;
    grabHoverPendingRef.current = null;
    grabHoverStore.clear();
  }, [activePageUrl, effectiveSessionId, grabHoverStore]);

  const activeTitleRaw = activeSession?.title?.trim() ?? "";
  const activeSessionTitle =
    activeTitleRaw &&
    activeTitleRaw.toLowerCase() !== "about:blank" &&
    activeTitleRaw.toLowerCase() !== "new tab"
      ? activeTitleRaw
      : projectName
        ? `Browser · ${projectName}`
        : "Browser";

  useEffect(() => {
    if (!activeSession) {
      return;
    }
    onTitleChangeRef.current?.(activeSessionTitle);
  }, [activeSession, activeSessionTitle]);

  const activeSessionFaviconUrl = activeSession?.favicon_url ?? null;

  useEffect(() => {
    if (!activeSession) {
      return;
    }
    onFaviconChangeRef.current?.(activeSessionFaviconUrl);
  }, [activeSession, activeSessionFaviconUrl]);

  useEffect(() => {
    if (boundMode) {
      return;
    }
    if (linkFlowGuardingSelection) {
      return;
    }
    if (
      visibleSessions.length > 0 &&
      (!activeSessionId ||
        !visibleSessions.some(
          (session) => session.session_id === activeSessionId,
        ))
    ) {
      const focusedSessionId =
        focusSessionId &&
        visibleSessions.some((session) => session.session_id === focusSessionId)
          ? focusSessionId
          : null;
      selectSession(focusedSessionId ?? visibleSessions[0]?.session_id ?? null);
    }
  }, [
    activeSessionId,
    boundMode,
    focusSessionId,
    linkFlowGuardingSelection,
    selectSession,
    visibleSessions,
  ]);

  const focusSessionAvailable = Boolean(
    focusSessionId &&
      spaceSessions.some((session) => session.session_id === focusSessionId),
  );
  useEffect(() => {
    if (!focusSessionId) {
      appliedFocusSessionIdRef.current = null;
    }
  }, [focusSessionId]);
  useEffect(() => {
    if (boundMode) {
      return;
    }
    if (!focusSessionId || !focusSessionAvailable) {
      return;
    }
    if (linkFlowGuardingSelection) {
      return;
    }
    if (appliedFocusSessionIdRef.current === focusSessionId) {
      return;
    }
    appliedFocusSessionIdRef.current = focusSessionId;
    selectSession(focusSessionId);
  }, [
    boundMode,
    focusSessionAvailable,
    focusSessionId,
    linkFlowGuardingSelection,
    selectSession,
  ]);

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

  const refreshHistory = useCallback(
    async (sessionId: string) => {
      if (!browser || typeof browser.getHistory !== "function") {
        return;
      }
      const sequence = (historySeqRef.current[sessionId] ?? 0) + 1;
      historySeqRef.current[sessionId] = sequence;
      try {
        const response = await browser.getHistory(sessionId);
        if (historySeqRef.current[sessionId] !== sequence) {
          return;
        }
        if (!mountedRef.current) {
          return;
        }
        setHistoryBySessionId((current) => ({
          ...current,
          [sessionId]: {
            canGoBack: response.can_go_back,
            canGoForward: response.can_go_forward,
            zoomPercent: response.zoom_percent,
          },
        }));
      } catch {
        // History availability is best-effort; keep the last cached state.
      }
    },
    [browser],
  );

  useEffect(() => {
    if (!effectiveSessionId) {
      return;
    }
    void refreshHistory(effectiveSessionId);
  }, [effectiveSessionId, refreshHistory]);

  // Reset the find bar on session changes and clear highlights on the previous
  // page best-effort so stale highlights never follow the user across tabs.
  useEffect(() => {
    const previous = previousFindSessionRef.current;
    if (previous === effectiveSessionId) {
      return;
    }
    previousFindSessionRef.current = effectiveSessionId;
    findSeqRef.current += 1;
    setFindOpen(false);
    setFindQuery("");
    setFindResult(null);
    if (previous && browser && typeof browser.findInPage === "function") {
      void browser
        .findInPage(previous, { text: "", forward: true, find_next: false })
        .catch(() => {});
    }
  }, [browser, effectiveSessionId]);

  const handleHostMessage = useCallback(
    (message: HostToClient) => {
      switch (message.type) {
        case "subscribed":
          store.upsertBrowserSession(hostId, message.session);
          if (message.session.last_error !== undefined) {
            setNavigationErrorsBySessionId((current) => ({
              ...current,
              [message.session.session_id]: message.session.last_error ?? null,
            }));
          }
          if (message.lease !== undefined) {
            store.setBrowserLease(
              hostId,
              message.session.session_id,
              message.lease ?? null,
            );
          }
          void refreshHistory(message.session.session_id);
          break;
        case "session_updated":
          store.upsertBrowserSession(hostId, message.session);
          if (
            message.session.handoff &&
            !isActiveHandoff(message.session.handoff)
          ) {
            setLocalHumanSessionId((current) =>
              current === message.session.session_id ? null : current,
            );
          }
          if (message.session.last_error !== undefined) {
            setNavigationErrorsBySessionId((current) => ({
              ...current,
              [message.session.session_id]: message.session.last_error ?? null,
            }));
          }
          void refreshHistory(message.session.session_id);
          break;
        case "lease_changed":
          store.setBrowserLease(
            hostId,
            message.session_id,
            message.lease ?? null,
          );
          if (
            message.lease?.owner_kind !== "agent" ||
            message.lease?.status !== "active"
          ) {
            store.setBrowserAgentCursor(hostId, message.session_id, null);
          }
          setLocalHumanSessionId((current) =>
            current === message.session_id &&
            (message.lease?.owner_kind !== "human" ||
              message.lease?.status !== "active")
              ? null
              : current,
          );
          break;
        case "agent_cursor":
          store.setBrowserAgentCursor(hostId, message.session_id, {
            x: message.x,
            y: message.y,
            action_kind: message.action_kind ?? null,
            label: message.label ?? null,
            timestamp_ms: message.timestamp_ms,
          });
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
          setLiveDownloadIds((current) =>
            current.includes(message.download.download_id)
              ? current
              : [...current, message.download.download_id],
          );
          setShelfDismissed(false);
          setDismissedDownloadAtById((current) => {
            if (!(message.download.download_id in current)) {
              return current;
            }
            const { [message.download.download_id]: _removed, ...rest } =
              current;
            return rest;
          });
          break;
        case "runtime_download_progress":
          store.setBrowserRuntimeProgress(hostId, message.progress);
          break;
        case "screencast_state":
          setScreencastActive(message.active);
          break;
        case "page_prompt":
          store.upsertBrowserPrompt(hostId, message.prompt);
          break;
        case "page_prompt_resolved":
          store.resolveBrowserPrompt(
            hostId,
            message.session_id,
            message.prompt_id,
          );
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
    [hostId, refreshHistory, store],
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

  const refreshUploads = useCallback(async () => {
    if (
      !browser ||
      !effectiveSessionId ||
      typeof browser.listUploads !== "function"
    ) {
      return;
    }
    try {
      const response = await browser.listUploads(effectiveSessionId);
      if (mountedRef.current) {
        setStagedUploadsBySessionId((current) => ({
          ...current,
          [effectiveSessionId]: response.files,
        }));
      }
    } catch {
      // Keep the last staged-uploads projection if the host cannot answer.
    }
  }, [browser, effectiveSessionId]);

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

  const clearConsoleLog = useCallback(async () => {
    if (!browser || !effectiveSessionId) {
      return;
    }
    try {
      await browser.clearConsole(effectiveSessionId);
      const current =
        store.getState().hosts[hostId]?.browser?.networkBySessionId?.[
          effectiveSessionId
        ];
      if (current) {
        store.setBrowserNetwork(hostId, effectiveSessionId, {
          ...current,
          console: [],
        });
      }
      await refreshAudit();
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  }, [browser, effectiveSessionId, hostId, refreshAudit, store]);

  useEffect(() => {
    if (downloadsOpen) {
      void refreshDownloads();
      void refreshUploads();
    }
  }, [downloadsOpen, refreshDownloads, refreshUploads]);

  useEffect(() => {
    if (auditOpen) {
      void refreshAudit();
    }
  }, [auditOpen, refreshAudit]);

  useEffect(() => {
    if (devtoolsOpen) {
      void refreshAudit();
    }
  }, [devtoolsOpen, refreshAudit]);

  const activeLease = effectiveSessionId
    ? (browserState.leasesBySessionId[effectiveSessionId] ?? null)
    : null;
  const activeLeaseHeld = activeLease?.status === "active";
  const activeHandoff = activeSession?.handoff ?? null;
  const handoffActive = isActiveHandoff(activeHandoff);
  const legacyWaiting =
    !activeHandoff && activeSession?.status === "waiting_human";
  const controlMode: BrowserControlMode = handoffActive
    ? "waiting_human"
    : activeLeaseHeld && activeLease.owner_kind === "human"
      ? "human"
      : localHumanSessionId === effectiveSessionId
        ? "human"
        : legacyWaiting
          ? "waiting_human"
          : activeLeaseHeld && activeLease.owner_kind === "agent"
            ? "agent"
            : "idle";

  const runNavigation = async (
    action: (sessionId: string) => Promise<{
      session: BrowserSession;
      navigation_error?: BrowserNavigationError | null;
    }>,
  ) => {
    if (!browser || !activeSession) {
      return;
    }
    setLoading(true);
    setActionError(null);
    setLinkOpenError(null);
    setLinkExternalError(null);
    try {
      const response = await action(activeSession.session_id);
      applyNavigationResponse(response.session.session_id, response);
      void refreshHistory(response.session.session_id);
    } catch (error) {
      setActionError(errorMessage(error));
    } finally {
      setLoading(false);
    }
  };

  const navigate = async (url: string) => {
    if (!browser || !activeSession) {
      return;
    }
    const client = browser;
    await runNavigation((sessionId) => client.navigate(sessionId, { url }));
  };

  const navigateHistory = async (
    action: (sessionId: string) => Promise<{
      session: BrowserSession;
      navigation_error?: BrowserNavigationError | null;
    }>,
  ) => {
    await runNavigation(action);
  };

  const handleProceedUnsafe = async (challengeId: string) => {
    if (
      !browser ||
      !effectiveSessionId ||
      typeof browser.trustLocalCertificate !== "function" ||
      certTrustBusy
    ) {
      return;
    }
    setCertTrustBusy(true);
    setCertTrustError(null);
    try {
      const response = await browser.trustLocalCertificate(
        effectiveSessionId,
        challengeId,
      );
      applyNavigationResponse(response.session.session_id, response);
      void refreshHistory(response.session.session_id);
    } catch (error) {
      if (mountedRef.current) {
        setCertTrustError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setCertTrustBusy(false);
      }
    }
  };

  const stopLoading = () => {
    if (!browser || !activeSession) {
      return;
    }
    setLoading(false);
    void browser.stop(activeSession.session_id).catch(() => {});
  };

  const runHandoffAction = async (
    sessionId: string,
    action: () => Promise<BrowserHandoffResponse>,
  ): Promise<boolean> => {
    if (controlBusyRef.current) {
      return false;
    }
    controlBusyRef.current = true;
    setControlBusy(true);
    setHandoffActionError(null);
    try {
      const response = await action();
      store.upsertBrowserSession(hostId, response.session);
      if (response.lease !== undefined) {
        store.setBrowserLease(hostId, sessionId, response.lease ?? null);
      }
      return true;
    } catch (error) {
      const message = errorMessage(error);
      setHandoffActionError(message);
      setActionError(message);
      return false;
    } finally {
      controlBusyRef.current = false;
      setControlBusy(false);
    }
  };

  const runControlAction = async (
    sessionId: string,
    action: () => Promise<BrowserLeaseResponse>,
  ): Promise<boolean> => {
    if (controlBusyRef.current) {
      return false;
    }
    controlBusyRef.current = true;
    setControlBusy(true);
    setActionError(null);
    try {
      const response = await action();
      store.setBrowserLease(hostId, sessionId, response.lease ?? null);
      return true;
    } catch (error) {
      setActionError(errorMessage(error));
      return false;
    } finally {
      controlBusyRef.current = false;
      setControlBusy(false);
    }
  };

  const takeControl = async (targetSessionId?: string) => {
    const sessionId = targetSessionId ?? activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    // Remove the Agent activity banner and cursor immediately while the lease commits.
    setLocalHumanSessionId(sessionId);
    store.setBrowserAgentCursor(hostId, sessionId, null);
    const ok = await runControlAction(sessionId, () =>
      browser.takeover(sessionId),
    );
    if (!ok) {
      setLocalHumanSessionId((current) =>
        current === sessionId ? null : current,
      );
      return;
    }
    if (
      sessionId !== activeSession?.session_id &&
      spaceSessions.some((session) => session.session_id === sessionId)
    ) {
      selectSession(sessionId);
    }
  };

  const returnControl = async () => {
    const sessionId = activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    if (handoffActive) {
      const ok = await runHandoffAction(sessionId, () =>
        browser.completeHandoff(sessionId, { by: "human" }),
      );
      if (ok) {
        setLocalHumanSessionId((current) =>
          current === sessionId ? null : current,
        );
        store.setBrowserAgentCursor(hostId, sessionId, null);
      }
      return;
    }
    const ok = await runControlAction(sessionId, () =>
      browser.releaseControl(sessionId),
    );
    if (ok) {
      setLocalHumanSessionId((current) =>
        current === sessionId ? null : current,
      );
    }
  };

  const cancelHandoff = async () => {
    const sessionId = activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    const ok = await runHandoffAction(sessionId, () =>
      browser.cancelHandoff(sessionId, { by: "human" }),
    );
    if (ok) {
      setLocalHumanSessionId((current) =>
        current === sessionId ? null : current,
      );
      store.setBrowserAgentCursor(hostId, sessionId, null);
    }
  };

  const extendHandoff = async () => {
    const sessionId = activeSession?.session_id;
    if (!browser || !sessionId || controlBusyRef.current) {
      return;
    }
    await runHandoffAction(sessionId, () => browser.extendHandoff(sessionId));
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

  const reloadSession = (ignoreCache = false) => {
    void navigateHistory((id) => {
      if (!browser) {
        return Promise.reject(new Error("browser unavailable"));
      }
      return ignoreCache
        ? browser.reload(id, { ignoreCache: true })
        : browser.reload(id);
    });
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

  const cancelDownload = async (downloadId: string) => {
    if (
      !browser ||
      !effectiveSessionId ||
      typeof browser.cancelDownload !== "function"
    ) {
      return;
    }
    setCancellingDownloadIds((current) =>
      current.includes(downloadId) ? current : [...current, downloadId],
    );
    setActionError(null);
    try {
      const updated = await browser.cancelDownload(
        effectiveSessionId,
        downloadId,
      );
      store.upsertBrowserDownload(hostId, updated);
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setCancellingDownloadIds((current) =>
          current.filter((id) => id !== downloadId),
        );
      }
    }
  };

  const stageUpload = async (sourcePath: string) => {
    const trimmed = sourcePath.trim();
    if (
      !trimmed ||
      !browser ||
      !effectiveSessionId ||
      typeof browser.stageUpload !== "function"
    ) {
      return;
    }
    setUploadStagingBusy(true);
    setUploadStagingError(null);
    try {
      const response = await browser.stageUpload(effectiveSessionId, trimmed);
      if (mountedRef.current) {
        setStagedUploadsBySessionId((current) => ({
          ...current,
          [effectiveSessionId]: response.files,
        }));
        showFeedback(t("Upload staged"));
      }
    } catch (error) {
      const message = errorMessage(error);
      if (mountedRef.current) {
        setUploadStagingError(message);
      }
      throw error instanceof Error ? error : new Error(message);
    } finally {
      if (mountedRef.current) {
        setUploadStagingBusy(false);
      }
    }
  };

  const pickUploadFile = async () => {
    try {
      const platform = await getPlatform();
      const picked = await platform.pickExternalPath("file");
      if (picked) {
        await stageUpload(picked);
      }
    } catch (error) {
      if (mountedRef.current) {
        setUploadStagingError(errorMessage(error));
      }
    }
  };

  const enqueueOpenUrl = useCallback((url: string) => {
    linkOpsPendingRef.current += 1;
    const queued = linkOpenChainRef.current
      .catch(() => {})
      .then(() => openUrlInHumanSessionRef.current(url))
      .finally(() => {
        linkOpsPendingRef.current = Math.max(0, linkOpsPendingRef.current - 1);
      });
    linkOpenChainRef.current = queued.catch(() => {});
    return queued;
  }, []);

  const openUrlInHumanSession = async (url: string) => {
    if (!browser || !activeSpace) {
      return;
    }
    const spaceId = activeSpace.space_id;
    const sequence = ++linkOpenSequenceRef.current;
    const currentBoundMode = boundMode;
    const boundSessionId = sessionId;
    setLinkOpenError(null);
    setLinkExternalError(null);
    setActionError(null);
    setLoading(true);
    setLinkOpening(url);
    let resolvedHuman: BrowserSession | null = null;
    try {
      if (currentBoundMode && typeof boundSessionId === "string") {
        let listedSessions: BrowserSession[] | null = null;
        try {
          listedSessions = await browser.listSessions();
          store.setBrowserSessions(hostId, listedSessions);
        } catch {
          listedSessions = null;
        }
        const liveSessions = listedSessions ?? spaceSessions;
        const isLive = (candidateId: string) =>
          liveSessions.some(
            (session) =>
              session.session_id === candidateId &&
              session.space_id === spaceId &&
              session.status !== "closed" &&
              session.status !== "crashed",
          );
        const activeCandidate = activeSessionIdRef.current;
        const targetId = isLive(boundSessionId)
          ? boundSessionId
          : activeCandidate && isLive(activeCandidate)
            ? activeCandidate
            : boundSessionId;
        reportActiveSession(targetId, true);
        if (mountedRef.current) {
          appliedFocusSessionIdRef.current = targetId;
          setActiveSessionId(targetId);
        }
        const takeoverResponse = await browser.takeover(targetId);
        store.setBrowserLease(hostId, targetId, takeoverResponse.lease ?? null);
        if (mountedRef.current) {
          setLocalHumanSessionId(targetId);
        }
        const navigateResponse = await browser.navigate(targetId, { url });
        applyNavigationResponse(
          navigateResponse.session.session_id,
          navigateResponse,
        );
        void refreshHistory(targetId);
        return;
      }
      const allSessions = await browser.listSessions();
      store.setBrowserSessions(hostId, allSessions);
      let runs: BrowserSubagentRun[] = [];
      let subagentListingFailed = false;
      try {
        runs = await browser.listSubagents(
          projectId ? { projectId } : threadId ? { threadId } : {},
        );
      } catch {
        // Without the subagent listing we cannot tell which sessions belong
        // to subagents, so never reuse an existing candidate; create a fresh
        // human session instead of risking a completed subagent session.
        runs = [];
        subagentListingFailed = true;
      }
      const agentRunSessionIds = new Set(runs.map((run) => run.session_id));
      const candidates: HumanSessionCandidate[] = [];
      if (!subagentListingFailed) {
        for (const session of allSessions) {
          if (session.space_id !== spaceId) {
            continue;
          }
          if (session.status === "closed" || session.status === "crashed") {
            continue;
          }
          if (agentRunSessionIds.has(session.session_id)) {
            continue;
          }
          try {
            const leaseResponse = await browser.lease(session.session_id);
            candidates.push({ session, lease: leaseResponse.lease ?? null });
          } catch {
            // Unknown ownership is not safely human: exclude this candidate.
          }
        }
      }
      let human = pickHumanBrowserSession(candidates, threadId);
      if (!human) {
        human = await browser.openSession({
          space_id: spaceId,
          thread_id: threadId ?? null,
          url: null,
        });
        store.upsertBrowserSession(hostId, human);
      }
      resolvedHuman = human;
      reportActiveSession(human.session_id, true);
      if (mountedRef.current) {
        appliedFocusSessionIdRef.current = human.session_id;
        setActiveSessionId(human.session_id);
      }
      const takeoverResponse = await browser.takeover(human.session_id);
      store.setBrowserLease(
        hostId,
        human.session_id,
        takeoverResponse.lease ?? null,
      );
      if (mountedRef.current) {
        setLocalHumanSessionId(human.session_id);
      }
      const navigateResponse = await browser.navigate(human.session_id, {
        url,
      });
      applyNavigationResponse(
        navigateResponse.session.session_id,
        navigateResponse,
      );
      void refreshHistory(human.session_id);
    } catch (error) {
      if (mountedRef.current && linkOpenSequenceRef.current === sequence) {
        setLinkOpenError({ url, message: errorMessage(error) });
      }
    } finally {
      if (
        currentBoundMode &&
        boundSessionId === null &&
        resolvedHuman !== null
      ) {
        onSessionResolvedRef.current?.(resolvedHuman);
      }
      if (mountedRef.current && linkOpenSequenceRef.current === sequence) {
        setLoading(false);
        setLinkOpening(null);
      }
    }
  };
  openUrlInHumanSessionRef.current = openUrlInHumanSession;

  const openLinkErrorInSystemBrowser = async (url: string) => {
    setLinkExternalError(null);
    try {
      const platform = await getPlatform();
      await platform.openExternalUrl(url);
    } catch (error) {
      if (mountedRef.current) {
        setLinkExternalError(errorMessage(error));
      }
    }
  };

  const clearFindHighlights = useCallback(
    (sessionId: string) => {
      if (!browser || typeof browser.findInPage !== "function") {
        return;
      }
      void browser
        .findInPage(sessionId, { text: "", forward: true, find_next: false })
        .catch(() => {});
    },
    [browser],
  );

  const openFind = () => {
    if (!effectiveSessionId) {
      return;
    }
    setFindOpen(true);
    setFindFocusSignal((signal) => signal + 1);
  };

  const closeFind = useCallback(() => {
    findSeqRef.current += 1;
    setFindOpen(false);
    setFindQuery("");
    setFindResult(null);
    if (effectiveSessionId) {
      clearFindHighlights(effectiveSessionId);
    }
  }, [clearFindHighlights, effectiveSessionId]);

  useEscapeDismiss(findOpen, closeFind);

  const requestFind = (
    sessionId: string,
    text: string,
    forward: boolean,
    findNext: boolean,
  ) => {
    if (!browser || typeof browser.findInPage !== "function") {
      return;
    }
    if (text.length === 0) {
      findSeqRef.current += 1;
      setFindResult(null);
      clearFindHighlights(sessionId);
      return;
    }
    const sequence = ++findSeqRef.current;
    void browser
      .findInPage(sessionId, { text, forward, find_next: findNext })
      .then((response) => {
        if (findSeqRef.current !== sequence || !mountedRef.current) {
          return;
        }
        setFindResult({
          matchesCount: response.matches_count,
          activeMatchOrdinal: response.active_match_ordinal,
        });
      })
      .catch(() => {});
  };

  const handleFindQueryChange = (next: string) => {
    setFindQuery(next);
    if (!effectiveSessionId) {
      return;
    }
    requestFind(effectiveSessionId, next, true, false);
  };

  const handleFindNext = () => {
    if (!effectiveSessionId || findQuery.length === 0) {
      return;
    }
    requestFind(effectiveSessionId, findQuery, true, true);
  };

  const handleFindPrevious = () => {
    if (!effectiveSessionId || findQuery.length === 0) {
      return;
    }
    requestFind(effectiveSessionId, findQuery, false, true);
  };

  const activeHostname = extractBrowserHostname(activeSession?.url);

  // Restore persisted per-site zoom, appearance, and fit-to-width whenever the
  // active session or its hostname changes.
  useEffect(() => {
    if (!effectiveSessionId) {
      return;
    }
    const siteKey = `${effectiveSessionId}\u0000${activeHostname ?? ""}`;
    if (lastAppliedSiteKeyRef.current === siteKey) {
      return;
    }
    lastAppliedSiteKeyRef.current = siteKey;

    const saved = getSiteDisplayPrefs(activeHostname);
    const nextFitWidth = Boolean(saved?.fitWidth);
    const nextAppearance: SiteAppearanceMode = saved?.appearance ?? "system";
    setFitWidth(nextFitWidth);
    setAppearance(nextAppearance);

    if (!browser || controlMode === "agent") {
      return;
    }

    const previousAppearance =
      lastAppliedAppearanceRef.current[effectiveSessionId];
    if (
      typeof browser.setAppearance === "function" &&
      (saved?.appearance !== undefined ||
        (previousAppearance !== undefined &&
          previousAppearance !== nextAppearance))
    ) {
      lastAppliedAppearanceRef.current[effectiveSessionId] = nextAppearance;
      void browser
        .setAppearance(effectiveSessionId, nextAppearance)
        .catch(() => {});
    }

    const previousSavedZoom =
      lastAppliedSavedZoomRef.current[effectiveSessionId];
    const targetZoom = saved?.zoomPercent;
    if (typeof browser.setZoom === "function") {
      if (targetZoom !== undefined) {
        lastAppliedSavedZoomRef.current[effectiveSessionId] = targetZoom;
        void browser
          .setZoom(effectiveSessionId, targetZoom)
          .then((response) => {
            if (!mountedRef.current) {
              return;
            }
            setHistoryBySessionId((current) => ({
              ...current,
              [effectiveSessionId]: {
                ...(current[effectiveSessionId] ?? DEFAULT_HISTORY),
                zoomPercent: response.percent,
              },
            }));
          })
          .catch(() => {});
      } else if (previousSavedZoom !== undefined && previousSavedZoom !== 100) {
        lastAppliedSavedZoomRef.current[effectiveSessionId] = undefined;
        void browser
          .setZoom(effectiveSessionId, 100)
          .then((response) => {
            if (!mountedRef.current) {
              return;
            }
            setHistoryBySessionId((current) => ({
              ...current,
              [effectiveSessionId]: {
                ...(current[effectiveSessionId] ?? DEFAULT_HISTORY),
                zoomPercent: response.percent,
              },
            }));
          })
          .catch(() => {});
      }
    }
  }, [activeHostname, browser, controlMode, effectiveSessionId]);

  const applyZoom = async (percent: number) => {
    if (
      !browser ||
      !effectiveSessionId ||
      controlMode === "agent" ||
      typeof browser.setZoom !== "function"
    ) {
      return;
    }
    const sessionId = effectiveSessionId;
    setActionError(null);
    try {
      const response = await browser.setZoom(sessionId, percent);
      if (!mountedRef.current) {
        return;
      }
      setHistoryBySessionId((current) => ({
        ...current,
        [sessionId]: {
          ...(current[sessionId] ?? DEFAULT_HISTORY),
          zoomPercent: response.percent,
        },
      }));
      updateSiteDisplayPrefs(activeHostname, {
        zoomPercent: response.percent,
      });
      lastAppliedSavedZoomRef.current[sessionId] =
        response.percent === 100 ? undefined : response.percent;
      showFeedback(t("Zoom {percent}%", { percent: response.percent }));
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const stepZoom = (direction: 1 | -1) => {
    const currentZoom = activeHistory.zoomPercent;
    if (direction > 0) {
      const next =
        ZOOM_PRESETS.find((preset) => preset > currentZoom) ??
        ZOOM_PRESETS[ZOOM_PRESETS.length - 1];
      void applyZoom(next);
      return;
    }
    const smaller = [...ZOOM_PRESETS]
      .reverse()
      .find((preset) => preset < currentZoom);
    void applyZoom(smaller ?? ZOOM_PRESETS[0]);
  };

  const applyViewportPreset = async (presetId: ViewportPresetId) => {
    if (
      !browser ||
      !effectiveSessionId ||
      controlMode === "agent" ||
      typeof browser.setViewport !== "function"
    ) {
      return;
    }
    const sessionId = effectiveSessionId;
    const preset = getViewportPreset(presetId);
    setActionError(null);
    try {
      await browser.setViewport(sessionId, toViewportRequest(preset));
      if (!mountedRef.current) {
        return;
      }
      setViewportPresetBySessionId((current) => ({
        ...current,
        [sessionId]: preset.id,
      }));
      const dims = formatViewportDimensions(preset);
      showFeedback(
        preset.reset
          ? t("Viewport: Responsive")
          : `${t(preset.label)} · ${dims}`,
      );
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const toggleFitWidth = () => {
    const next = !fitWidth;
    setFitWidth(next);
    updateSiteDisplayPrefs(activeHostname, { fitWidth: next });
    showFeedback(next ? t("Fit to width: On") : t("Fit to width: Off"));
  };

  const applyAppearance = async (mode: SiteAppearanceMode) => {
    if (
      !browser ||
      !effectiveSessionId ||
      controlMode === "agent" ||
      typeof browser.setAppearance !== "function"
    ) {
      return;
    }
    const sessionId = effectiveSessionId;
    setActionError(null);
    try {
      await browser.setAppearance(sessionId, mode);
      if (!mountedRef.current) {
        return;
      }
      setAppearance(mode);
      lastAppliedAppearanceRef.current[sessionId] = mode;
      updateSiteDisplayPrefs(activeHostname, { appearance: mode });
      const label =
        mode === "light"
          ? t("Light")
          : mode === "dark"
            ? t("Dark")
            : t("System");
      showFeedback(t("Appearance: {mode}", { mode: label }));
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const copyPageUrl = async () => {
    const url = activeSession?.url?.trim();
    if (!url) {
      return;
    }
    try {
      if (
        navigator.clipboard &&
        typeof navigator.clipboard.writeText === "function"
      ) {
        await navigator.clipboard.writeText(url);
      }
      if (mountedRef.current) {
        showFeedback(t("URL copied"));
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const openSessionInSystemBrowser = async () => {
    const url = activeSession?.url;
    if (!isHttpUrl(url)) {
      return;
    }
    setActionError(null);
    try {
      const platform = await getPlatform();
      await platform.openExternalUrl(url ?? "");
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const activeSpaceId = activeSpace?.space_id ?? null;

  const listSpaceLocalServers = useCallback(
    async (spaceId: string): Promise<BrowserLocalServerEntry[]> => {
      if (!browser || typeof browser.listLocalServers !== "function") {
        return [];
      }
      return browser.listLocalServers(spaceId);
    },
    [browser],
  );

  const allowSpaceLocalServer = useCallback(
    async (
      spaceId: string,
      request: AllowLocalServerRequest,
    ): Promise<BrowserSpace | undefined> => {
      if (!browser || typeof browser.allowLocalServer !== "function") {
        return undefined;
      }
      const updatedSpace = await browser.allowLocalServer(spaceId, request);
      const existing = store.getState().hosts[hostId]?.browser?.spaces ?? [];
      if (existing.length > 0) {
        store.setBrowserSpaces(
          hostId,
          existing.some((item) => item.space_id === updatedSpace.space_id)
            ? existing.map((item) =>
                item.space_id === updatedSpace.space_id ? updatedSpace : item,
              )
            : [...existing, updatedSpace],
        );
      }
      return updatedSpace;
    },
    [browser, hostId, store],
  );

  const listSpaceVisits = useCallback(
    async (
      spaceId: string,
      options?: { query?: string; limit?: number },
    ): Promise<BrowserVisitEntry[]> => {
      if (!browser || typeof browser.listVisits !== "function") {
        return [];
      }
      return browser.listVisits(spaceId, options);
    },
    [browser],
  );

  const deleteSpaceVisit = useCallback(
    async (spaceId: string, visitId: string): Promise<void> => {
      if (!browser || typeof browser.deleteVisit !== "function") {
        return;
      }
      await browser.deleteVisit(spaceId, visitId);
    },
    [browser],
  );

  const restoreSpaceVisits = useCallback(
    async (
      spaceId: string,
      visits: BrowserVisitEntry[],
    ): Promise<BrowserVisitEntry[]> => {
      if (!browser || typeof browser.restoreVisits !== "function") {
        return [];
      }
      return browser.restoreVisits(spaceId, visits);
    },
    [browser],
  );

  const handleOmniboxListVisits = useCallback(
    async (query: string, limit: number): Promise<BrowserVisitEntry[]> => {
      if (!activeSpaceId) {
        return [];
      }
      return listSpaceVisits(activeSpaceId, {
        query: query.length > 0 ? query : undefined,
        limit,
      });
    },
    [activeSpaceId, listSpaceVisits],
  );

  const handleOmniboxDeleteVisit = useCallback(
    async (visitId: string): Promise<void> => {
      if (!activeSpaceId) {
        return;
      }
      await deleteSpaceVisit(activeSpaceId, visitId);
    },
    [activeSpaceId, deleteSpaceVisit],
  );

  const switchToSession = (targetSessionId: string) => {
    if (onSwitchSession) {
      onSwitchSession(targetSessionId);
      return;
    }
    clearLinkErrors();
    selectSession(targetSessionId);
  };

  const handleActivateSession = (targetSessionId: string) => {
    switchToSession(targetSessionId);
  };

  const handleOpenQuickLink = (targetSessionId: string) => {
    switchToSession(targetSessionId);
  };

  const clearAnnotationSelection = () => {
    selectionScreenshotSeqRef.current += 1;
    selectionScreenshotRequestRef.current = null;
    selectionScreenshotBlobRef.current = null;
    annotationSelectionRef.current = null;
    setAnnotationSelection(null);
    grabHoverSeqRef.current += 1;
    grabHoverPendingRef.current = null;
    grabHoverStore.clear();
  };

  const activateInteractMode = (mode: BrowserAiMode | null) => {
    interactModeRef.current = mode;
    setInteractModeState(mode);
    clearAnnotationSelection();
  };

  const toggleInteractMode = (mode: BrowserAiMode) => {
    activateInteractMode(interactModeRef.current === mode ? null : mode);
  };

  const beginSelectionScreenshot = (payload: BrowserGrabPayload) => {
    const sequence = ++selectionScreenshotSeqRef.current;
    selectionScreenshotBlobRef.current = null;
    selectionScreenshotRequestRef.current = null;
    const hash = payload.screenshot_blob_sha256 ?? null;
    if (
      !hash ||
      !browser ||
      typeof browser.fetchScreenshotBlob !== "function"
    ) {
      return;
    }
    const request = browser.fetchScreenshotBlob(hash);
    selectionScreenshotRequestRef.current = request;
    void request
      .then((blob) => {
        if (sequence !== selectionScreenshotSeqRef.current) {
          return;
        }
        selectionScreenshotBlobRef.current = blob;
        selectionScreenshotRequestRef.current = null;
        if (mountedRef.current) {
          setAnnotationSelection((current) => {
            if (!current || current.payload !== payload || current.busy) {
              return current;
            }
            const next = { ...current, screenshotReady: true };
            annotationSelectionRef.current = next;
            return next;
          });
        }
      })
      .catch(() => {
        if (sequence === selectionScreenshotSeqRef.current) {
          selectionScreenshotRequestRef.current = null;
        }
      });
  };

  const handleGrabHover = (x: number, y: number) => {
    const sessionId = effectiveSessionId;
    if (
      !browser ||
      !sessionId ||
      interactModeRef.current !== "annotate" ||
      annotationSelectionRef.current !== null ||
      typeof browser.grabHover !== "function"
    ) {
      return;
    }
    const sequence = ++grabHoverSeqRef.current;
    if (grabHoverInFlightRef.current) {
      grabHoverPendingRef.current = { x, y, sessionId, sequence };
      return;
    }
    grabHoverInFlightRef.current = true;
    const run = async (first: {
      x: number;
      y: number;
      sessionId: string;
      sequence: number;
    }) => {
      let current: {
        x: number;
        y: number;
        sessionId: string;
        sequence: number;
      } | null = first;
      try {
        while (current) {
          const point = current;
          try {
            const activeClient = browserRef.current;
            if (activeClient && typeof activeClient.grabHover === "function") {
              const response = await activeClient.grabHover(point.sessionId, {
                x: point.x,
                y: point.y,
              });
              if (
                point.sequence === grabHoverSeqRef.current &&
                point.sessionId === effectiveSessionIdRef.current &&
                interactModeRef.current === "annotate" &&
                annotationSelectionRef.current === null
              ) {
                grabHoverStore.set(response.found ? response : null);
              }
            }
          } catch {
            if (
              point.sequence === grabHoverSeqRef.current &&
              point.sessionId === effectiveSessionIdRef.current
            ) {
              grabHoverStore.clear();
            }
          }
          current = grabHoverPendingRef.current;
          grabHoverPendingRef.current = null;
        }
      } finally {
        grabHoverInFlightRef.current = false;
      }
    };
    void run({ x, y, sessionId, sequence });
  };

  const handleGrabHoverLeave = () => {
    grabHoverSeqRef.current += 1;
    grabHoverPendingRef.current = null;
    grabHoverStore.clear();
  };

  const handleGrabPick = async (x: number, y: number) => {
    const sessionId = effectiveSessionId;
    if (
      !browser ||
      !sessionId ||
      interactModeRef.current !== "annotate" ||
      annotationSelectionRef.current?.busy ||
      typeof browser.grabElement !== "function"
    ) {
      return;
    }
    try {
      const response = await browser.grabElement(sessionId, {
        x,
        y,
        include_screenshot: true,
      });
      if (
        interactModeRef.current !== "annotate" ||
        annotationSelectionRef.current?.busy
      ) {
        return;
      }
      if (mountedRef.current) {
        setInspectedElement(response.payload);
        grabHoverSeqRef.current += 1;
        grabHoverPendingRef.current = null;
        grabHoverStore.clear();
        const selection: BrowserPageAnnotationSelection = {
          payload: response.payload,
          phase: "actions",
          comment: "",
          busy: false,
          screenshotReady: false,
        };
        annotationSelectionRef.current = selection;
        setAnnotationSelection(selection);
        beginSelectionScreenshot(response.payload);
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const handlePageAnnotationComment = () => {
    const current = annotationSelectionRef.current;
    if (!current || current.busy || current.phase === "comment") {
      return;
    }
    const next: BrowserPageAnnotationSelection = {
      ...current,
      phase: "comment",
      comment: current.comment ?? "",
    };
    annotationSelectionRef.current = next;
    setAnnotationSelection(next);
  };

  const handlePageAnnotationCancelComment = () => {
    const current = annotationSelectionRef.current;
    if (!current || current.busy || current.phase === "actions") {
      return;
    }
    const next: BrowserPageAnnotationSelection = {
      ...current,
      phase: "actions",
    };
    annotationSelectionRef.current = next;
    setAnnotationSelection(next);
  };

  const resolveSelectionScreenshotBlob = async (
    payload: BrowserGrabPayload,
  ): Promise<Blob | null> => {
    let screenshotBlob = selectionScreenshotBlobRef.current;
    const hash = payload.screenshot_blob_sha256 ?? null;
    if (!screenshotBlob && hash) {
      const pending = selectionScreenshotRequestRef.current;
      if (pending) {
        try {
          screenshotBlob = await pending;
        } catch {
          screenshotBlob = null;
        }
      } else if (browser && typeof browser.fetchScreenshotBlob === "function") {
        try {
          screenshotBlob = await browser.fetchScreenshotBlob(hash);
        } catch {
          screenshotBlob = null;
        }
      }
    }
    return screenshotBlob;
  };

  const handlePageAnnotationSaveComment = async (comment: string) => {
    const selection = annotationSelectionRef.current;
    if (!selection || selection.busy) {
      return;
    }
    if (!targetThreadId) {
      setActionError(t("Open a thread to add annotations"));
      return;
    }
    const busySelection: BrowserPageAnnotationSelection = {
      ...selection,
      busy: true,
    };
    annotationSelectionRef.current = busySelection;
    setAnnotationSelection(busySelection);
    setActionError(null);
    try {
      const screenshotBlob = await resolveSelectionScreenshotBlob(
        selection.payload,
      );
      await attachGrabAnnotationToComposer({
        threadId: targetThreadId,
        payload: selection.payload,
        comment,
        screenshotBlob,
        viewport: canvasViewportRef.current,
        onUploadAttachment,
      });
      if (annotationSelectionRef.current === busySelection) {
        clearAnnotationSelection();
        activateInteractMode(null);
      }
      showFeedback(t("Added to pending annotations"));
    } catch (error) {
      if (mountedRef.current) {
        if (annotationSelectionRef.current === busySelection) {
          const reset: BrowserPageAnnotationSelection = {
            ...busySelection,
            busy: false,
          };
          annotationSelectionRef.current = reset;
          setAnnotationSelection(reset);
        }
        setActionError(errorMessage(error));
      }
    }
  };

  const handlePageAnnotationAddToChat = async () => {
    const selection = annotationSelectionRef.current;
    if (!selection || !targetThreadId || selection.busy) {
      return;
    }
    const busySelection: BrowserPageAnnotationSelection = {
      ...selection,
      busy: true,
    };
    annotationSelectionRef.current = busySelection;
    setAnnotationSelection(busySelection);
    setActionError(null);
    try {
      const screenshotBlob = await resolveSelectionScreenshotBlob(
        selection.payload,
      );
      await attachGrabContextToComposer({
        threadId: targetThreadId,
        payload: selection.payload,
        screenshotBlob,
        onUploadAttachment,
      });
      if (annotationSelectionRef.current === busySelection) {
        clearAnnotationSelection();
        activateInteractMode(null);
      }
      showFeedback(t("Attached to thread"));
    } catch (error) {
      if (mountedRef.current) {
        if (annotationSelectionRef.current === busySelection) {
          const reset: BrowserPageAnnotationSelection = {
            ...busySelection,
            busy: false,
          };
          annotationSelectionRef.current = reset;
          setAnnotationSelection(reset);
        }
        setActionError(errorMessage(error));
      }
    }
  };

  const handlePageAnnotationDismiss = () => {
    if (annotationSelectionRef.current?.busy) {
      return;
    }
    clearAnnotationSelection();
  };

  const handleSaveAnnotationEditComment = (comment: string) => {
    const target = annotationEditTarget;
    if (!target) {
      return;
    }
    requestComposerAnnotationUpdate(
      target.threadId,
      target.annotation.id,
      comment,
    );
    setAnnotationEditTarget(null);
    showFeedback(t("Comment saved"));
  };

  const handleDismissAnnotationEdit = () => {
    setAnnotationEditTarget(null);
  };

  const inspectElementAt = async (point: { x: number; y: number }) => {
    const sessionId = effectiveSessionId;
    if (!browser || !sessionId || typeof browser.grabElement !== "function") {
      return;
    }
    setDevtoolsOpen(true);
    setDevtoolsTab("elements");
    setActionError(null);
    try {
      const response = await browser.grabElement(sessionId, {
        x: point.x,
        y: point.y,
        include_screenshot: false,
      });
      if (mountedRef.current) {
        setInspectedElement(response.payload);
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const restoreDiscardedSession = async () => {
    if (
      !browser ||
      !effectiveSessionId ||
      restoringMemorySessionId === effectiveSessionId
    ) {
      return;
    }
    const sessionId = effectiveSessionId;
    setRestoringMemorySessionId(sessionId);
    setActionError(null);
    try {
      const restored = await browser.restoreSession(sessionId);
      if (mountedRef.current) {
        store.upsertBrowserSession(hostId, restored);
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setRestoringMemorySessionId((current) =>
          current === sessionId ? null : current,
        );
      }
    }
  };

  const applyUpdatedSpace = (updated: BrowserSpace) => {
    const existing = store.getState().hosts[hostId]?.browser?.spaces ?? [];
    store.setBrowserSpaces(
      hostId,
      existing.some((item) => item.space_id === updated.space_id)
        ? existing.map((item) =>
            item.space_id === updated.space_id ? updated : item,
          )
        : [...existing, updated],
    );
  };

  const createBrowserSpace = async (
    name: string,
    targetProjectId: string | null,
  ) => {
    if (!browser) {
      throw new Error("browser unavailable");
    }
    await browser.createSpace({
      project_id: targetProjectId,
      name,
      display_mode: "headless",
    });
    const spaces = await browser.listSpaces(targetProjectId ?? undefined);
    store.setBrowserSpaces(hostId, spaces);
  };

  const deleteBrowserSpace = async (spaceId: string) => {
    if (!browser) {
      throw new Error("browser unavailable");
    }
    await browser.deleteSpace(spaceId);
    const spaces = await browser.listSpaces(projectId ?? undefined);
    store.setBrowserSpaces(hostId, spaces);
  };

  const respondPagePrompt = async (
    sessionId: string,
    promptId: string,
    request: BrowserPromptRespondRequest,
  ) => {
    if (!browser) {
      throw new Error("browser unavailable");
    }
    await browser.respondPrompt(sessionId, promptId, request);
    store.resolveBrowserPrompt(hostId, sessionId, promptId);
  };

  const persistAnnotations = (next: BrowserAnnotation[]) => {
    const limited = next.slice(0, MAX_BROWSER_ANNOTATIONS);
    annotationsRef.current = limited;
    setAnnotations(limited);
    saveBrowserAnnotations(activePageUrl, limited);
  };

  const handleDeleteAnnotation = (id: string) => {
    persistAnnotations(removeBrowserAnnotation(annotationsRef.current, id));
  };

  const revokeScreenshotSheetUrl = () => {
    const url = screenshotSheetUrlRef.current;
    screenshotSheetUrlRef.current = null;
    if (
      url &&
      typeof URL !== "undefined" &&
      typeof URL.revokeObjectURL === "function"
    ) {
      URL.revokeObjectURL(url);
    }
  };

  const closeScreenshotSheet = () => {
    revokeScreenshotSheetUrl();
    setScreenshotSheet(null);
    setScreenshotActionBusy(false);
  };

  const handleScreenshot = async () => {
    if (!browser || !effectiveSessionId) {
      return;
    }
    if (
      typeof browser.screenshot !== "function" ||
      typeof browser.fetchScreenshotBlob !== "function"
    ) {
      setActionError(t("Screenshot capture is unavailable on this host."));
      return;
    }
    setScreenshotBusy(true);
    setActionError(null);
    try {
      const response = await browser.screenshot(effectiveSessionId, {
        full_page: false,
      });
      const blob = await browser.fetchScreenshotBlob(response.blob_sha256);
      let url: string | null = null;
      if (
        typeof URL !== "undefined" &&
        typeof URL.createObjectURL === "function"
      ) {
        try {
          url = URL.createObjectURL(blob);
        } catch {
          url = null;
        }
      }
      if (!url) {
        try {
          url = await readBlobAsDataUrl(blob);
        } catch {
          url = null;
        }
      }
      if (!mountedRef.current) {
        if (
          url &&
          typeof URL !== "undefined" &&
          typeof URL.revokeObjectURL === "function"
        ) {
          URL.revokeObjectURL(url);
        }
        return;
      }
      revokeScreenshotSheetUrl();
      screenshotSheetUrlRef.current = url;
      const fileName = response.blob_sha256
        ? `browser-screenshot-${response.blob_sha256.slice(0, 8)}.png`
        : "browser-screenshot.png";
      setScreenshotSheet({
        blob,
        url,
        width: response.width,
        height: response.height,
        sha: response.blob_sha256,
        fileName,
      });
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setScreenshotBusy(false);
      }
    }
  };

  const handleCopyScreenshot = async () => {
    const sheet = screenshotSheet;
    if (!sheet) {
      return;
    }
    setScreenshotActionBusy(true);
    setActionError(null);
    try {
      if (
        typeof navigator === "undefined" ||
        !navigator.clipboard ||
        typeof navigator.clipboard.write !== "function" ||
        typeof ClipboardItem === "undefined"
      ) {
        throw new Error(
          t("Clipboard image copy is not supported in this browser."),
        );
      }
      await navigator.clipboard.write([
        new ClipboardItem({ "image/png": sheet.blob }),
      ]);
      if (mountedRef.current) {
        showFeedback(t("Screenshot copied"));
        closeScreenshotSheet();
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setScreenshotActionBusy(false);
      }
    }
  };

  const handleDownloadScreenshot = () => {
    const sheet = screenshotSheet;
    if (!sheet?.url) {
      return;
    }
    try {
      const anchor = document.createElement("a");
      anchor.href = sheet.url;
      anchor.download = sheet.fileName;
      anchor.style.display = "none";
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    }
  };

  const handleAttachScreenshot = async () => {
    const sheet = screenshotSheet;
    if (!sheet || !targetThreadId) {
      return;
    }
    setScreenshotActionBusy(true);
    setActionError(null);
    try {
      if (!onUploadAttachment) {
        throw new Error(t("attachment upload is unavailable"));
      }
      const file = new File([sheet.blob], sheet.fileName, {
        type: sheet.blob.type || "image/png",
      });
      const attachment = await onUploadAttachment(targetThreadId, file);
      requestComposerInsert(targetThreadId, "", [attachment]);
      if (mountedRef.current) {
        showFeedback(t("Attached to thread"));
        closeScreenshotSheet();
      }
    } catch (error) {
      if (mountedRef.current) {
        setActionError(errorMessage(error));
      }
    } finally {
      if (mountedRef.current) {
        setScreenshotActionBusy(false);
      }
    }
  };

  const handleAttachDrawToThread = async (blob: Blob) => {
    if (!targetThreadId || !onUploadAttachment) {
      throw new Error(t("attachment upload is unavailable"));
    }
    const file = new File([blob], `browser-annotation-${Date.now()}.png`, {
      type: "image/png",
    });
    const attachment = await onUploadAttachment(targetThreadId, file);
    requestComposerInsert(targetThreadId, "", [attachment]);
  };

  const handleRootKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.defaultPrevented) {
      return;
    }
    const key = event.key.toLowerCase();
    const selection = annotationSelectionRef.current;
    if (selection && selection.phase === "actions") {
      const target = event.target;
      const isEditable =
        target instanceof HTMLElement &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.isContentEditable);
      if (
        !event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        !event.shiftKey &&
        key === "c" &&
        !isEditable
      ) {
        event.preventDefault();
        event.stopPropagation();
        handlePageAnnotationComment();
        return;
      }
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.shiftKey &&
        !event.altKey &&
        key === "l" &&
        !isEditable
      ) {
        event.preventDefault();
        event.stopPropagation();
        void handlePageAnnotationAddToChat();
        return;
      }
    }
    if ((event.metaKey || event.ctrlKey) && event.altKey && key === "i") {
      if (!effectiveSessionId) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      setDevtoolsOpen((open) => !open);
      return;
    }
    if (!(event.metaKey || event.ctrlKey) || event.altKey) {
      return;
    }
    if (event.shiftKey && key === "c") {
      if (!effectiveSessionId) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      activateInteractMode("annotate");
      return;
    }
    if (!event.shiftKey && key === "l") {
      event.preventDefault();
      event.stopPropagation();
      addressInputRef.current?.focus();
      addressInputRef.current?.select();
      return;
    }
    if (!event.shiftKey && key === "f") {
      if (!effectiveSessionId) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      openFind();
      return;
    }
    if (key === "r") {
      if (!effectiveSessionId) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      reloadSession(event.shiftKey);
      return;
    }
    if (!event.shiftKey && event.key === "[") {
      if (!effectiveSessionId || !activeHistory.canGoBack) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      void navigateHistory((id) => {
        if (!browser) {
          return Promise.reject(new Error("browser unavailable"));
        }
        return browser.back(id);
      });
      return;
    }
    if (!event.shiftKey && event.key === "]") {
      if (!effectiveSessionId || !activeHistory.canGoForward) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      void navigateHistory((id) => {
        if (!browser) {
          return Promise.reject(new Error("browser unavailable"));
        }
        return browser.forward(id);
      });
      return;
    }
    if (event.key === "=" || event.key === "+") {
      if (!effectiveSessionId || controlMode === "agent") {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      stepZoom(1);
      return;
    }
    if (!event.shiftKey && (event.key === "-" || event.key === "_")) {
      if (!effectiveSessionId || controlMode === "agent") {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      stepZoom(-1);
      return;
    }
    if (!event.shiftKey && event.key === "0") {
      if (!effectiveSessionId || controlMode === "agent") {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      void applyZoom(100);
    }
  };

  const downloads = effectiveSessionId
    ? (browserState.downloadsBySessionId[effectiveSessionId] ?? [])
    : [];
  const liveDownloadIdSet = useMemo(
    () => new Set(liveDownloadIds),
    [liveDownloadIds],
  );
  const cancellingDownloadIdSet = useMemo(
    () => new Set(cancellingDownloadIds),
    [cancellingDownloadIds],
  );
  const shelfDownloads = useMemo(() => {
    const visible = downloads.filter((download) => {
      if (
        dismissedDownloadAtById[download.download_id] === download.updated_at
      ) {
        return false;
      }
      return (
        download.status === "downloading" ||
        download.status === "pending" ||
        download.status === "pending_approval" ||
        download.status === "denied" ||
        download.status === "failed" ||
        liveDownloadIdSet.has(download.download_id)
      );
    });
    return visible.sort(
      (left, right) =>
        (right.updated_at ?? right.created_at) -
        (left.updated_at ?? left.created_at),
    );
  }, [dismissedDownloadAtById, downloads, liveDownloadIdSet]);
  const stagedUploads = effectiveSessionId
    ? (stagedUploadsBySessionId[effectiveSessionId] ?? [])
    : [];
  const activeViewportPresetId: ViewportPresetId = effectiveSessionId
    ? (viewportPresetBySessionId[effectiveSessionId] ?? "responsive")
    : "responsive";
  const activeViewportPreset = getViewportPreset(activeViewportPresetId);
  const emulatedViewport = activeViewportPreset.reset
    ? null
    : {
        width: activeViewportPreset.width,
        height: activeViewportPreset.height,
      };
  const showDownloadShelf = Boolean(
    activeSpace &&
      activeSession &&
      !shelfDismissed &&
      shelfDownloads.length > 0,
  );
  useEffect(() => {
    if (showDownloadShelf) {
      void refreshUploads();
    }
  }, [refreshUploads, showDownloadShelf]);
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
  const pagePrompts = effectiveSessionId
    ? (browserState.promptsBySessionId[effectiveSessionId] ?? [])
    : [];
  const agentCursor = effectiveSessionId
    ? (browserState.agentCursorBySessionId[effectiveSessionId] ?? null)
    : null;
  const visibleError = actionError ?? streamError;
  const activeHistory = effectiveSessionId
    ? (historyBySessionId[effectiveSessionId] ?? DEFAULT_HISTORY)
    : DEFAULT_HISTORY;
  const quickLinks = spaceSessions
    .filter(
      (session) =>
        session.session_id !== effectiveSessionId &&
        !agentSessionIds.has(session.session_id) &&
        isHttpUrl(session.url),
    )
    .map((session) => ({
      sessionId: session.session_id,
      label: browserSessionLabel(session),
      url: session.url,
    }));
  const rawNavigationError = effectiveSessionId
    ? navigationErrorsBySessionId[effectiveSessionId] !== undefined
      ? navigationErrorsBySessionId[effectiveSessionId]
      : (activeSession?.last_error ?? null)
    : null;
  const activeNavigationError =
    rawNavigationError &&
    effectiveSessionId &&
    dismissedErrorOccurredAtBySessionId[effectiveSessionId] ===
      rawNavigationError.occurred_at
      ? null
      : rawNavigationError;
  const startPageVisible = Boolean(
    activeSession &&
      isBlankBrowserUrl(activeSession.url) &&
      !activeNavigationError &&
      !loading &&
      !booting &&
      !linkFlowGuardingSelection,
  );

  // Consume a pending link-open request once boot, runtime and space are ready.
  useEffect(() => {
    if (!browser || !activeSpace) {
      return;
    }
    if (booting || bootError || !runtimeReady) {
      return;
    }
    if (!pendingOpenRequest) {
      return;
    }
    if (consumedRequestIdsRef.current.has(pendingOpenRequest.id)) {
      return;
    }
    consumedRequestIdsRef.current.add(pendingOpenRequest.id);
    while (consumedRequestIdsRef.current.size > MAX_CONSUMED_REQUEST_IDS) {
      const oldest = consumedRequestIdsRef.current.values().next().value;
      if (oldest === undefined) {
        break;
      }
      consumedRequestIdsRef.current.delete(oldest);
    }
    onOpenUrlHandledRef.current?.(pendingOpenRequest.id);
    if (pendingOpenRequest.editAnnotation) {
      setAnnotationEditTarget(pendingOpenRequest.editAnnotation);
      selectionScreenshotSeqRef.current += 1;
      selectionScreenshotRequestRef.current = null;
      selectionScreenshotBlobRef.current = null;
      annotationSelectionRef.current = null;
      setAnnotationSelection(null);
      grabHoverSeqRef.current += 1;
      grabHoverPendingRef.current = null;
      grabHoverStore.clear();
      interactModeRef.current = null;
      setInteractModeState(null);
    }
    void enqueueOpenUrl(pendingOpenRequest.url);
  }, [
    activeSpace,
    bootError,
    booting,
    browser,
    enqueueOpenUrl,
    pendingOpenRequest,
    runtimeReady,
  ]);

  return (
    <section
      aria-label="Browser panel"
      className="@container flex h-full min-h-0 flex-col bg-surface/40"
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
          canGoBack={activeHistory.canGoBack}
          canGoForward={activeHistory.canGoForward}
          loading={loading || Boolean(activeSession.loading)}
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
          onReload={() => reloadSession(false)}
          onHardReload={() => reloadSession(true)}
          onStop={stopLoading}
          onNavigate={(url) => void navigate(url)}
          addressInputRef={addressInputRef}
          spaceName={activeSpace.name || projectName || "Browser"}
          sessions={switchableSessions}
          activeSessionId={effectiveSessionId}
          onActivateSession={handleActivateSession}
          onListVisits={handleOmniboxListVisits}
          onDeleteVisit={handleOmniboxDeleteVisit}
          nativeWindowSupported={nativeWindowSupported}
          onOpenNativeWindow={() => void openNativeWindow()}
          downloads={downloads}
          downloadsOpen={downloadsOpen}
          onToggleDownloads={() => setDownloadsOpen((open) => !open)}
          auditOpen={auditOpen}
          onToggleAudit={() => setAuditOpen((open) => !open)}
          devtoolsOpen={devtoolsOpen}
          onToggleDevTools={() => setDevtoolsOpen((open) => !open)}
          onScreenshot={() => void handleScreenshot()}
          screenshotBusy={screenshotBusy}
          onOpenPolicy={() => setPolicyOpen(true)}
          onOpenExternal={() => void openSessionInSystemBrowser()}
          zoomPercent={activeHistory.zoomPercent}
          zoomDisabled={controlMode === "agent"}
          onZoomChange={(percent) => void applyZoom(percent)}
          onResetZoom={() => void applyZoom(100)}
          viewportPresetId={activeViewportPresetId}
          viewportDisabled={controlMode === "agent"}
          onViewportPresetChange={(presetId) =>
            void applyViewportPreset(presetId)
          }
          fitWidth={fitWidth}
          onToggleFitWidth={toggleFitWidth}
          appearance={appearance}
          appearanceDisabled={controlMode === "agent"}
          onAppearanceChange={(mode) => void applyAppearance(mode)}
          findOpen={findOpen}
          findQuery={findQuery}
          findResult={findResult}
          findFocusSignal={findFocusSignal}
          onFindOpen={openFind}
          onFindClose={closeFind}
          onFindQueryChange={handleFindQueryChange}
          onFindNext={handleFindNext}
          onFindPrevious={handleFindPrevious}
          interactMode={interactMode}
          onToggleInteractMode={toggleInteractMode}
          controlMode={controlMode}
          controlBusy={controlBusy}
          onTakeControl={() => void takeControl()}
          onReturnControl={() => void returnControl()}
        />
      ) : null}

      {showDownloadShelf ? (
        <BrowserDownloadShelf
          downloads={shelfDownloads}
          stagedUploads={stagedUploads}
          cancellingIds={cancellingDownloadIdSet}
          uploadBusy={uploadStagingBusy}
          uploadError={uploadStagingError}
          canPickUploadFile={platformMode === "desktop"}
          onCancelDownload={(downloadId) => void cancelDownload(downloadId)}
          onReveal={(path) => void revealDownload(path)}
          onDismissItem={(download: BrowserDownload) => {
            setDismissedDownloadAtById((current) => ({
              ...current,
              [download.download_id]: download.updated_at,
            }));
          }}
          onCloseShelf={() => setShelfDismissed(true)}
          onOpenDrawer={() => setDownloadsOpen(true)}
          onStageUpload={stageUpload}
          onPickUploadFile={pickUploadFile}
        />
      ) : null}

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
                  <CardTitle>{t("Browser unavailable")}</CardTitle>
                </div>
              </CardHeader>
              <CardContent className="text-xs text-muted-foreground">
                {t(
                  "This host did not provide a browser endpoint, so the isolated browser workbench cannot open.",
                )}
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
                  <CardTitle>
                    {t("Browser workbench failed to start")}
                  </CardTitle>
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
              <Spinner size="md" className="text-accent" />
              {t("Preparing isolated browser space…")}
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
            visible={visible}
          />
        ) : (
          <div
            className={cn(
              "relative flex min-h-0 min-w-0 flex-1",
              devtoolsPosition === "right" ? "flex-row" : "flex-col",
            )}
            data-browser-split-container=""
          >
            <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
              {desktopNativeSurface && effectiveSessionId && activeSession ? (
                <DesktopBrowserSurface
                  sessionId={effectiveSessionId}
                  spaceId={activeSession.space_id}
                  threadId={activeSession.thread_id ?? threadId ?? null}
                  initialUrl={activeSession.url || "about:blank"}
                  visible={visible}
                  inputLocked={
                    controlMode === "agent" &&
                    activeSession.status !== "waiting_human"
                  }
                  onTakeControl={
                    effectiveSessionId
                      ? () => void takeControl(effectiveSessionId)
                      : undefined
                  }
                  handoff={activeHandoff}
                  legacyWaiting={legacyWaiting}
                  handoffBusy={controlBusy}
                  handoffError={handoffActionError}
                  nativeWindowSupported={nativeWindowSupported}
                  onOpenNativeWindow={() => void openNativeWindow()}
                  onReturnControl={() => void returnControl()}
                  onCancelHandoff={() => void cancelHandoff()}
                  onExtendHandoff={() => void extendHandoff()}
                  interactMode={interactMode}
                  grabHoverStore={grabHoverStore}
                  onGrabHover={(x, y) => handleGrabHover(x, y)}
                  onGrabHoverLeave={handleGrabHoverLeave}
                  onGrabPick={(x, y) => void handleGrabPick(x, y)}
                  annotations={annotations}
                  annotationSelection={annotationSelection}
                  annotationEditTarget={
                    annotationEditTarget?.annotation ?? null
                  }
                  onPageAnnotationComment={handlePageAnnotationComment}
                  onPageAnnotationCancelComment={
                    handlePageAnnotationCancelComment
                  }
                  onPageAnnotationSaveComment={handlePageAnnotationSaveComment}
                  onPageAnnotationAddToChat={() =>
                    void handlePageAnnotationAddToChat()
                  }
                  onPageAnnotationDismiss={handlePageAnnotationDismiss}
                  onDeleteAnnotation={handleDeleteAnnotation}
                  onSaveAnnotationEditComment={handleSaveAnnotationEditComment}
                  onDismissAnnotationEdit={handleDismissAnnotationEdit}
                  canAddPageAnnotationToChat={Boolean(targetThreadId)}
                  pageAnnotationBusy={Boolean(annotationSelection?.busy)}
                  onExitInteractMode={() => activateInteractMode(null)}
                  onViewportSizeChange={(width, height) => {
                    canvasViewportRef.current = { width, height };
                  }}
                  emulatedViewport={emulatedViewport}
                  zoomPercent={activeHistory.zoomPercent}
                  fitWidth={fitWidth}
                />
              ) : (
                <BrowserCanvas
                  stream={stream}
                  live={Boolean(activeSession)}
                  streamStatus={streamStatus}
                  controlMode={controlMode}
                  sessionStatus={activeSession?.status}
                  handoff={activeHandoff}
                  handoffBusy={controlBusy}
                  handoffError={handoffActionError}
                  onCancelHandoff={() => void cancelHandoff()}
                  onExtendHandoff={() => void extendHandoff()}
                  runtime={runtime}
                  runtimeProgress={runtimeProgress}
                  runtimeBusy={runtimeBusy}
                  onDownloadRuntime={() => void downloadRuntime()}
                  nativeWindowSupported={nativeWindowSupported}
                  onOpenNativeWindow={() => void openNativeWindow()}
                  onReturnControl={() => void returnControl()}
                  onImplicitTakeover={
                    effectiveSessionId
                      ? () => void takeControl(effectiveSessionId)
                      : undefined
                  }
                  agentCursor={agentCursor}
                  fitWidth={fitWidth}
                  emulatedViewport={emulatedViewport}
                  onContextMenu={(position, pagePoint) => {
                    setContextMenu(position);
                    setContextMenuPagePoint(
                      pagePoint ?? { x: position.x, y: position.y },
                    );
                  }}
                  visible={visible}
                  error={null}
                  interactMode={interactMode}
                  grabHoverStore={grabHoverStore}
                  onGrabHover={(x, y) => handleGrabHover(x, y)}
                  onGrabHoverLeave={handleGrabHoverLeave}
                  onGrabPick={(x, y) => void handleGrabPick(x, y)}
                  onViewportSizeChange={(width, height) => {
                    canvasViewportRef.current = { width, height };
                  }}
                  annotations={annotations}
                  annotationSelection={annotationSelection}
                  annotationEditTarget={
                    annotationEditTarget?.annotation ?? null
                  }
                  onPageAnnotationComment={handlePageAnnotationComment}
                  onPageAnnotationCancelComment={
                    handlePageAnnotationCancelComment
                  }
                  onPageAnnotationSaveComment={handlePageAnnotationSaveComment}
                  onPageAnnotationAddToChat={() =>
                    void handlePageAnnotationAddToChat()
                  }
                  onPageAnnotationDismiss={handlePageAnnotationDismiss}
                  onDeleteAnnotation={handleDeleteAnnotation}
                  onSaveAnnotationEditComment={handleSaveAnnotationEditComment}
                  onDismissAnnotationEdit={handleDismissAnnotationEdit}
                  canAddPageAnnotationToChat={Boolean(targetThreadId)}
                  pageAnnotationBusy={Boolean(annotationSelection?.busy)}
                  onExitInteractMode={() => activateInteractMode(null)}
                  onAttachDrawToThread={handleAttachDrawToThread}
                  canAttachDrawToThread={Boolean(
                    targetThreadId && onUploadAttachment,
                  )}
                />
              )}
              {activeSession?.discarded ? (
                <div
                  data-testid="browser-memory-saver-card"
                  className="absolute inset-0 z-20 flex items-center justify-center bg-scrim/30 p-4 backdrop-blur-[1px]"
                >
                  <Card className="w-full max-w-sm border-border-strong shadow-2xl">
                    <CardHeader>
                      <div className="flex items-center gap-2">
                        <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-accent/15 text-accent">
                          <Moon aria-hidden="true" className="size-4" />
                        </span>
                        <CardTitle>{t("Memory Saver")}</CardTitle>
                      </div>
                    </CardHeader>
                    <CardContent className="flex flex-col gap-3 text-xs">
                      <p className="leading-relaxed text-muted-foreground">
                        {t(
                          "This tab is sleeping to save memory. Wake it to continue browsing.",
                        )}
                      </p>
                      <div>
                        <Button
                          size="sm"
                          disabled={
                            restoringMemorySessionId === effectiveSessionId
                          }
                          onClick={() => void restoreDiscardedSession()}
                        >
                          <Moon aria-hidden="true" className="size-3.5" />
                          {t("Wake tab")}
                        </Button>
                      </div>
                    </CardContent>
                  </Card>
                </div>
              ) : null}
              {feedbackBadge ? (
                <div
                  key={feedbackBadge.id}
                  role="status"
                  aria-live="polite"
                  data-testid="browser-feedback-badge"
                  className="pointer-events-none absolute top-3 right-3 z-30 rounded-full border border-border-strong bg-surface-raised/95 px-2.5 py-1 text-xs font-medium text-foreground shadow-lg backdrop-blur"
                >
                  {feedbackBadge.text}
                </div>
              ) : null}
              {startPageVisible ? (
                <BrowserStartPage
                  key={effectiveSessionId ?? "start-page"}
                  spaceId={activeSpaceId}
                  projectId={projectId}
                  apiBaseUrl={client.baseUrl ?? browser?.baseUrl}
                  apiToken={client.token}
                  quickLinks={quickLinks}
                  onNavigate={(url) => void navigate(url)}
                  onOpenSession={handleOpenQuickLink}
                  onListLocalServers={listSpaceLocalServers}
                  onAllowLocalServer={allowSpaceLocalServer}
                  onListVisits={listSpaceVisits}
                  onDeleteVisit={deleteSpaceVisit}
                  onRestoreVisits={restoreSpaceVisits}
                />
              ) : null}
              {activeNavigationError && !linkOpenError ? (
                <BrowserErrorOverlay
                  key={`${effectiveSessionId ?? "session"}-${activeNavigationError.occurred_at}`}
                  error={activeNavigationError}
                  proceedBusy={certTrustBusy}
                  proceedError={certTrustError}
                  onRetry={() => {
                    if (activeNavigationError.url) {
                      void navigate(activeNavigationError.url);
                    } else {
                      reloadSession(false);
                    }
                  }}
                  onProceedUnsafe={(challengeId) =>
                    void handleProceedUnsafe(challengeId)
                  }
                  onOpenExternal={() =>
                    void openLinkErrorInSystemBrowser(activeNavigationError.url)
                  }
                  onDismiss={() => {
                    if (effectiveSessionId) {
                      setDismissedErrorOccurredAtBySessionId((current) => ({
                        ...current,
                        [effectiveSessionId]: activeNavigationError.occurred_at,
                      }));
                    }
                    setCertTrustError(null);
                  }}
                />
              ) : null}
              {linkOpening ? (
                <div className="pointer-events-none absolute inset-x-3 top-3 z-20 flex justify-center">
                  <div
                    role="status"
                    className="flex max-w-full items-center gap-2 rounded-full border border-border/70 bg-surface-raised/90 px-3 py-1.5 text-xs text-muted-foreground shadow-lg backdrop-blur"
                  >
                    <Spinner size="md" className="shrink-0 text-accent" />
                    <span className="shrink-0">正在打开</span>
                    <span className="min-w-0 truncate font-mono text-[11px] text-foreground">
                      {linkOpening}
                    </span>
                  </div>
                </div>
              ) : null}
              {linkOpenError ? (
                <div className="absolute inset-0 z-30 flex items-center justify-center bg-surface/85 p-4 backdrop-blur-sm">
                  <Card
                    className="w-full max-w-md border-danger/40 shadow-2xl"
                    data-testid="browser-link-error"
                  >
                    <CardHeader>
                      <div className="flex items-center gap-2">
                        <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-danger-surface text-danger">
                          <AlertTriangle
                            aria-hidden="true"
                            className="size-4"
                          />
                        </span>
                        <CardTitle>页面加载失败</CardTitle>
                      </div>
                    </CardHeader>
                    <CardContent className="flex flex-col gap-2.5 text-xs">
                      <p className="font-mono break-all text-muted-foreground">
                        {linkOpenError.url}
                      </p>
                      <p role="alert" className="break-words text-danger">
                        {linkOpenError.message}
                      </p>
                      {linkExternalError ? (
                        <p role="alert" className="break-words text-danger">
                          {linkExternalError}
                        </p>
                      ) : null}
                      <div className="flex flex-wrap gap-2">
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={() => {
                            setLinkOpenError(null);
                            setLinkExternalError(null);
                            void enqueueOpenUrl(linkOpenError.url);
                          }}
                        >
                          <RefreshCw aria-hidden="true" className="size-3.5" />
                          重试
                        </Button>
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={() =>
                            void openLinkErrorInSystemBrowser(linkOpenError.url)
                          }
                        >
                          <ExternalLink
                            aria-hidden="true"
                            className="size-3.5"
                          />
                          用系统浏览器打开
                        </Button>
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={() => {
                            setLinkOpenError(null);
                            setLinkExternalError(null);
                          }}
                        >
                          关闭
                        </Button>
                      </div>
                    </CardContent>
                  </Card>
                </div>
              ) : null}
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
            </div>
            {devtoolsOpen ? (
              <BrowserDevToolsDock
                open={devtoolsOpen}
                onClose={() => setDevtoolsOpen(false)}
                tab={devtoolsTab}
                onTabChange={setDevtoolsTab}
                dockPosition={devtoolsPosition}
                dockRatio={devtoolsRatio}
                onDockPositionChange={(position) => {
                  setDevtoolsPosition(position);
                  setDevtoolsRatio(position === "right" ? 45 : 40);
                }}
                onDockRatioChange={setDevtoolsRatio}
                inspectedElement={inspectedElement}
                network={auditNetwork}
                actions={auditActions}
                sessionId={effectiveSessionId}
                threadId={targetThreadId}
                onRefresh={() => void refreshAudit()}
                onClearConsole={() => void clearConsoleLog()}
              />
            ) : null}
          </div>
        )}

        <BrowserDownloadsDrawer
          open={downloadsOpen}
          onClose={() => setDownloadsOpen(false)}
          downloads={downloads}
          stagedUploads={stagedUploads}
          cancellingIds={cancellingDownloadIdSet}
          uploadBusy={uploadStagingBusy}
          uploadError={uploadStagingError}
          canPickUploadFile={platformMode === "desktop"}
          onRefresh={() => {
            void refreshDownloads();
            void refreshUploads();
          }}
          onReveal={(path) => void revealDownload(path)}
          onCancelDownload={(downloadId) => void cancelDownload(downloadId)}
          onStageUpload={stageUpload}
          onPickUploadFile={pickUploadFile}
        />
        <BrowserContextMenu
          open={contextMenu !== null}
          position={contextMenu}
          onClose={() => setContextMenu(null)}
          canGoBack={activeHistory.canGoBack}
          canGoForward={activeHistory.canGoForward}
          canCopyUrl={Boolean(activeSession?.url?.trim())}
          canOpenExternal={isHttpUrl(activeSession?.url)}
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
          onReload={() => reloadSession(false)}
          onHardReload={() => reloadSession(true)}
          canInspect={Boolean(effectiveSessionId)}
          onInspect={() => {
            const point =
              contextMenuPagePoint ??
              (contextMenu
                ? { x: contextMenu.x, y: contextMenu.y }
                : { x: 0, y: 0 });
            void inspectElementAt(point);
          }}
          onCopyUrl={() => void copyPageUrl()}
          onOpenExternal={() => void openSessionInSystemBrowser()}
          onFindInPage={openFind}
          onOpenDownloads={() => setDownloadsOpen(true)}
        />
        <BrowserAuditDrawer
          open={auditOpen}
          onClose={() => setAuditOpen(false)}
          network={auditNetwork}
          actions={auditActions}
          onRefresh={() => void refreshAudit()}
        />
        <BrowserPolicyDrawer
          open={policyOpen}
          onClose={() => setPolicyOpen(false)}
          spaces={browserState.spaces}
          activeSpaceId={activeSpaceId}
          projectId={projectId}
          onCreateSpace={createBrowserSpace}
          onDeleteSpace={deleteBrowserSpace}
          browserClient={browser}
          onSpaceUpdated={applyUpdatedSpace}
        />
        <BrowserPagePromptDialog
          prompts={pagePrompts}
          onRespond={respondPagePrompt}
        />
        {screenshotSheet ? (
          <BrowserScreenshotSheet
            blobUrl={screenshotSheet.url}
            width={screenshotSheet.width}
            height={screenshotSheet.height}
            fileName={screenshotSheet.fileName}
            busy={screenshotActionBusy}
            onClose={closeScreenshotSheet}
            onCopy={() => void handleCopyScreenshot()}
            onDownload={handleDownloadScreenshot}
            onAttach={() => void handleAttachScreenshot()}
            canAttach={Boolean(targetThreadId)}
          />
        ) : null}
      </div>
    </section>
  );
}
