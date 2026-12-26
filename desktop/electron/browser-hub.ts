import { createHash, randomUUID } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import {
  type BrowserWindow,
  type Debugger,
  type Event as ElectronEvent,
  session as electronSession,
  type Session,
  shell,
  type WebContents,
  type WebPreferences,
  webContents,
} from "electron";

type PolicyDecision = "allow" | "ask" | "deny";

type BrowserSpaceRecord = {
  space_id: string;
  project_id: string | null;
  name: string;
  profile_dir_name: string;
  display_mode: "headful" | "headless";
  policy: {
    default_read: PolicyDecision;
    default_execute: PolicyDecision;
    default_download: PolicyDecision;
    default_upload: PolicyDecision;
    allow_script_evaluation: boolean;
    trusted_dev_origins: string[];
    allowed_origins: string[];
    blocked_origins: string[];
    allowed_localhost_ports: number[];
    rules: unknown[];
    updated_at: number;
  };
  status: "active" | "idle" | "starting" | "crashed" | "closed";
  browser_version?: string | null;
  pid?: number | null;
  created_at: number;
  updated_at: number;
};

type BrowserSessionRecord = {
  session_id: string;
  space_id: string;
  thread_id: string | null;
  target_id: string | null;
  url: string;
  title: string;
  favicon_url: string | null;
  muted: boolean;
  loading: boolean;
  status: "active" | "idle" | "waiting_human" | "closed" | "crashed";
  last_snapshot_id: string | null;
  created_at: number;
  updated_at: number;
};

type BrowserDownloadRecord = {
  download_id: string;
  session_id: string;
  url: string;
  filename: string;
  mime: string;
  size_bytes: number;
  total_bytes: number | null;
  received_bytes: number;
  sandbox_path: string;
  status: "downloading" | "completed" | "cancelled" | "failed";
  created_at: number;
  updated_at: number;
};

type ControlLeaseRecord = {
  session_id: string;
  lease_id: string;
  owner_kind: "human" | "agent";
  owner_id: string;
  fencing_token: number;
  status: "active" | "released" | "expired" | "revoked";
  acquired_at: number;
  expires_at: number;
  updated_at: number;
};

type PageRecord = {
  sessionId: string;
  guest: WebContents;
  refs: Map<string, { x: number; y: number }>;
  lastSnapshotId: string | null;
  zoomPercent: number;
  listenersInstalled: boolean;
};

type PersistedState = {
  spaces: BrowserSpaceRecord[];
  sessions: BrowserSessionRecord[];
};

export type BrowserHubOptions = {
  statePath: string;
  downloadsDir: string;
  getWindow: () => BrowserWindow | null;
};

const DEFAULT_POLICY: BrowserSpaceRecord["policy"] = {
  default_read: "allow",
  default_execute: "allow",
  default_download: "allow",
  default_upload: "allow",
  allow_script_evaluation: true,
  trusted_dev_origins: [],
  allowed_origins: [],
  blocked_origins: [],
  allowed_localhost_ports: [],
  rules: [],
  updated_at: 0,
};

const ATTACH_MARKER_PATTERN =
  /^data:text\/html,braid-browser-attach-([0-9a-f-]+)$/;

function now(): number {
  return Date.now();
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

function resolveLocalUrl(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "about:blank";
  }
  if (trimmed === "about:blank") {
    return trimmed;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed)) {
    return trimmed;
  }
  return `https://${trimmed}`;
}

function isAllowedNavigationUrl(raw: string): boolean {
  if (raw === "about:blank") {
    return true;
  }
  try {
    const url = new URL(raw);
    return url.protocol === "http:" || url.protocol === "https:";
  } catch {
    return false;
  }
}

function modifierMask(modifiers: unknown): number {
  if (!Array.isArray(modifiers)) {
    return 0;
  }
  let mask = 0;
  for (const modifier of modifiers) {
    switch (String(modifier).toLowerCase()) {
      case "alt":
        mask |= 1;
        break;
      case "control":
      case "ctrl":
        mask |= 2;
        break;
      case "meta":
      case "cmd":
      case "command":
        mask |= 4;
        break;
      case "shift":
        mask |= 8;
        break;
      default:
        break;
    }
  }
  return mask;
}

const VIRTUAL_KEY_CODES: Record<string, number> = {
  Backspace: 8,
  Tab: 9,
  Enter: 13,
  Escape: 27,
  " ": 32,
  PageUp: 33,
  PageDown: 34,
  End: 35,
  Home: 36,
  ArrowLeft: 37,
  ArrowUp: 38,
  ArrowRight: 39,
  ArrowDown: 40,
  Delete: 46,
};

function keyPayload(
  key: string,
  modifiers: unknown,
  type: "keyDown" | "keyUp",
): Record<string, unknown> {
  const mask = modifierMask(modifiers);
  const payload: Record<string, unknown> = {
    type,
    key,
    modifiers: mask,
  };
  const virtualKey = VIRTUAL_KEY_CODES[key];
  if (virtualKey !== undefined) {
    payload.windowsVirtualKeyCode = virtualKey;
    payload.nativeVirtualKeyCode = virtualKey;
  } else if (key.length === 1) {
    const upper = key.toUpperCase();
    if (upper >= "A" && upper <= "Z") {
      payload.windowsVirtualKeyCode = upper.charCodeAt(0);
      payload.code = `Key${upper}`;
    } else if (key >= "0" && key <= "9") {
      payload.windowsVirtualKeyCode = key.charCodeAt(0);
      payload.code = `Digit${key}`;
    }
  }
  if (type === "keyDown" && key.length === 1 && (mask & (1 | 2 | 4)) === 0) {
    payload.text = key;
    payload.unmodifiedText = key;
  }
  return payload;
}

function makeAction(
  session: BrowserSessionRecord,
  kind: string,
  input: string,
  finalUrl: string,
  facts: string[],
): Record<string, unknown> {
  const started = now();
  return {
    action_id: randomUUID(),
    session_id: session.session_id,
    turn_id: null,
    actor: "human",
    tool: "browser.act",
    origin: originOf(finalUrl),
    action_kind: kind,
    input_digest: `sha256:${createHash("sha256").update(input).digest("hex")}`,
    result_status: "ok",
    host_facts: {
      facts,
      final_url: finalUrl,
      origin: originOf(finalUrl),
      navigation_hops: [],
      blocked_redirect_count: 0,
      uploads_cleared: false,
      masked: false,
      download_path: null,
      screenshot_blob_sha256: null,
    },
    approval_id: null,
    trace_id: randomUUID(),
    started_at: started,
    finished_at: now(),
  };
}

function originOf(rawUrl: string): string {
  try {
    const url = new URL(rawUrl);
    return `${url.protocol}//${url.host}`;
  } catch {
    return "";
  }
}

function contentTypeFor(pathname: string): string {
  const ext = path.extname(pathname).toLowerCase();
  const map: Record<string, string> = {
    ".html": "text/html",
    ".htm": "text/html",
    ".css": "text/css",
    ".js": "text/javascript",
    ".mjs": "text/javascript",
    ".json": "application/json",
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".gif": "image/gif",
    ".svg": "image/svg+xml",
    ".pdf": "application/pdf",
    ".txt": "text/plain",
    ".woff": "font/woff",
    ".woff2": "font/woff2",
  };
  return map[ext] ?? "application/octet-stream";
}

/**
 * Electron-native local browser hub (Orca-style):
 * - renderer embeds each page as a sandboxed <webview> guest;
 * - main gates `will-attach-webview` and owns page metadata/navigation;
 * - main attaches `webContents.debugger` on demand for agent actions, snapshots and screenshots.
 */
export class DesktopBrowserHub {
  private readonly options: BrowserHubOptions;
  private window: BrowserWindow | null = null;
  private spaces: BrowserSpaceRecord[] = [];
  private sessions: BrowserSessionRecord[] = [];
  private downloads: BrowserDownloadRecord[] = [];
  private screenshots = new Map<string, { bytes: Buffer; mime: string }>();
  private leases = new Map<string, ControlLeaseRecord>();
  private pages = new Map<string, PageRecord>();
  private pageSessionByWebContentsId = new Map<number, string>();
  private admittedGuests = new Set<number>();
  private pendingAttach = new Map<
    string,
    { sessionId: string; partition: string; expiresAt: number }
  >();
  private configuredPartitions = new Set<string>();
  private persistTimer: ReturnType<typeof setTimeout> | null = null;
  private bridgeServer: http.Server | null = null;
  private bridgeToken: string | null = null;
  private bridgeEventSeq = 0;
  private bridgeEvents: Array<{ seq: number; event: Record<string, unknown> }> =
    [];

  constructor(options: BrowserHubOptions) {
    this.options = options;
    this.loadState();
  }

  installWebviewPolicy(win: BrowserWindow): void {
    this.window = win;
    const host = win.webContents;
    host.on("will-attach-webview", (event, webPreferences, params) =>
      this.onWillAttach(event, webPreferences, params),
    );
    host.on("did-attach-webview", (_event, guest) => this.onDidAttach(guest));
    win.on("closed", () => {
      if (this.window === win) {
        this.window = null;
      }
    });
  }

  private loadState(): void {
    try {
      const raw = fs.readFileSync(this.options.statePath, "utf8");
      const parsed = JSON.parse(raw) as Partial<PersistedState>;
      this.spaces = Array.isArray(parsed.spaces) ? parsed.spaces : [];
      this.sessions = Array.isArray(parsed.sessions) ? parsed.sessions : [];
    } catch {
      this.spaces = [];
      this.sessions = [];
    }
  }

  private persist(): void {
    if (this.persistTimer !== null) {
      clearTimeout(this.persistTimer);
      this.persistTimer = null;
    }
    try {
      fs.mkdirSync(path.dirname(this.options.statePath), { recursive: true });
      const payload: PersistedState = {
        spaces: this.spaces,
        sessions: this.sessions,
      };
      const tmp = `${this.options.statePath}.tmp`;
      fs.writeFileSync(tmp, JSON.stringify(payload, null, 2), "utf8");
      fs.renameSync(tmp, this.options.statePath);
    } catch {
      // State persistence is best-effort; the live session still works.
    }
  }

  private schedulePersist(): void {
    if (this.persistTimer !== null) {
      return;
    }
    this.persistTimer = setTimeout(() => {
      this.persistTimer = null;
      this.persist();
    }, 150);
  }

  private emit(message: Record<string, unknown>): void {
    this.bridgeEventSeq += 1;
    this.bridgeEvents.push({
      seq: this.bridgeEventSeq,
      event: clone(message),
    });
    if (this.bridgeEvents.length > 500) {
      this.bridgeEvents.splice(0, this.bridgeEvents.length - 500);
    }
    const win = this.options.getWindow();
    if (win && !win.isDestroyed()) {
      win.webContents.send("braid://browser-event", message);
    }
  }

  /** Start the loopback JSON-RPC bridge consumed by the Rust control plane. */
  async startBridgeServer(): Promise<{ url: string; token: string }> {
    if (this.bridgeServer && this.bridgeToken) {
      const address = this.bridgeServer.address();
      const port = address && typeof address === "object" ? address.port : 0;
      return { url: `http://127.0.0.1:${port}/rpc`, token: this.bridgeToken };
    }
    const token = randomUUID();
    const server = http.createServer((request, response) => {
      void this.handleBridgeRequest(request, response, token);
    });
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => resolve());
    });
    this.bridgeServer = server;
    this.bridgeToken = token;
    const address = server.address();
    const port = address && typeof address === "object" ? address.port : 0;
    return { url: `http://127.0.0.1:${port}/rpc`, token };
  }

  private async handleBridgeRequest(
    request: http.IncomingMessage,
    response: http.ServerResponse,
    expectedToken: string,
  ): Promise<void> {
    const send = (status: number, payload: unknown): void => {
      if (response.writableEnded) {
        return;
      }
      const body = JSON.stringify(payload);
      response.writeHead(status, {
        "content-type": "application/json",
        "content-length": Buffer.byteLength(body),
      });
      response.end(body);
    };
    try {
      if (request.method !== "POST" || request.url !== "/rpc") {
        send(404, { ok: false, error: "not found" });
        return;
      }
      const authorization = request.headers.authorization ?? "";
      if (authorization !== `Bearer ${expectedToken}`) {
        send(401, { ok: false, error: "unauthorized" });
        return;
      }
      const chunks: Buffer[] = [];
      let total = 0;
      for await (const chunk of request) {
        const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        total += buffer.length;
        if (total > 64 * 1024 * 1024) {
          send(413, { ok: false, error: "request body too large" });
          return;
        }
        chunks.push(buffer);
      }
      const parsed = JSON.parse(Buffer.concat(chunks).toString("utf8")) as {
        method?: unknown;
        params?: unknown;
      };
      const method = typeof parsed.method === "string" ? parsed.method : "";
      const params =
        parsed.params !== null &&
        typeof parsed.params === "object" &&
        !Array.isArray(parsed.params)
          ? (parsed.params as Record<string, unknown>)
          : {};
      const result = await this.call(method, params);
      send(200, { ok: true, result });
    } catch (error) {
      send(200, {
        ok: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  }

  private ensureSpaceRecord(
    spaceId: string,
    raw?: Record<string, unknown>,
  ): BrowserSpaceRecord {
    const existing = this.spaces.find(
      (candidate) => candidate.space_id === spaceId,
    );
    if (existing) {
      return existing;
    }
    const ts = now();
    const rawPolicy =
      raw?.policy && typeof raw.policy === "object"
        ? (raw.policy as Record<string, unknown>)
        : {};
    const policy: BrowserSpaceRecord["policy"] = {
      ...clone(DEFAULT_POLICY),
      ...(rawPolicy as Partial<BrowserSpaceRecord["policy"]>),
      updated_at:
        typeof rawPolicy.updated_at === "number" ? rawPolicy.updated_at : now(),
    };
    const space: BrowserSpaceRecord = {
      space_id: spaceId,
      project_id: typeof raw?.project_id === "string" ? raw.project_id : null,
      name: typeof raw?.name === "string" ? raw.name : "Browser",
      profile_dir_name:
        typeof raw?.profile_dir_name === "string"
          ? raw.profile_dir_name
          : spaceId,
      display_mode: raw?.display_mode === "headless" ? "headless" : "headful",
      policy,
      status: "active",
      browser_version:
        typeof raw?.browser_version === "string"
          ? raw.browser_version
          : "electron",
      pid: null,
      created_at: typeof raw?.created_at === "number" ? raw.created_at : ts,
      updated_at: ts,
    };
    this.spaces.push(space);
    this.schedulePersist();
    return space;
  }

  private ensureSessionRecord(
    payload: Record<string, unknown>,
  ): BrowserSessionRecord {
    const sessionId = String(payload.session_id ?? payload.sessionId ?? "");
    if (!sessionId) {
      throw new Error("browser session id is required");
    }
    const existing = this.sessions.find(
      (candidate) => candidate.session_id === sessionId,
    );
    if (existing) {
      const patch: Partial<BrowserSessionRecord> = {};
      if (
        typeof payload.url === "string" &&
        payload.url &&
        existing.url === "about:blank"
      ) {
        patch.url = resolveLocalUrl(payload.url);
      }
      if (
        typeof payload.thread_id === "string" &&
        existing.thread_id === null
      ) {
        patch.thread_id = payload.thread_id;
      }
      if (Object.keys(patch).length > 0) {
        Object.assign(existing, patch, { updated_at: now() });
        this.schedulePersist();
      }
      return existing;
    }
    const spaceId = String(
      payload.space_id ?? payload.spaceId ?? this.ensureDefaultSpace().space_id,
    );
    this.ensureSpaceRecord(spaceId);
    const ts = now();
    const url = resolveLocalUrl(String(payload.url ?? "about:blank"));
    const session: BrowserSessionRecord = {
      session_id: sessionId,
      space_id: spaceId,
      thread_id:
        typeof payload.thread_id === "string" ? payload.thread_id : null,
      target_id: null,
      url,
      title: "",
      favicon_url: null,
      muted: false,
      loading: url !== "about:blank",
      status: "active",
      last_snapshot_id: null,
      created_at: ts,
      updated_at: ts,
    };
    this.sessions.push(session);
    this.schedulePersist();
    return session;
  }

  private partitionForSpace(spaceId: string): string {
    return `persist:braid-local-${spaceId.replace(/[^a-zA-Z0-9_-]/g, "_")}`;
  }

  private configureSession(partition: string): Session {
    const target = electronSession.fromPartition(partition);
    if (this.configuredPartitions.has(partition)) {
      return target;
    }
    this.configuredPartitions.add(partition);
    target.setPermissionRequestHandler((_contents, _permission, callback) => {
      callback(false);
    });
    target.setPermissionCheckHandler(() => false);
    target.on("will-download", (_event, item) => {
      this.handleDownload(partition, item);
    });
    return target;
  }

  private handleDownload(partition: string, item: Electron.DownloadItem): void {
    const session = this.sessions.find(
      (candidate) =>
        candidate.status !== "closed" &&
        this.partitionForSpace(candidate.space_id) === partition,
    );
    if (!session) {
      item.cancel();
      return;
    }
    const rawName = path.basename(item.getFilename() || "download");
    const filename =
      Array.from(rawName, (character) =>
        character.charCodeAt(0) < 0x20 ||
        character === "/" ||
        character === "\\"
          ? "_"
          : character,
      ).join("") || "download";
    fs.mkdirSync(this.options.downloadsDir, { recursive: true });
    let target = path.join(this.options.downloadsDir, filename);
    const ext = path.extname(filename);
    const base = filename.slice(0, filename.length - ext.length);
    let suffix = 1;
    while (fs.existsSync(target)) {
      target = path.join(
        this.options.downloadsDir,
        `${base} (${suffix})${ext}`,
      );
      suffix += 1;
    }
    item.setSavePath(target);
    const download: BrowserDownloadRecord = {
      download_id: randomUUID(),
      session_id: session.session_id,
      url: item.getURL(),
      filename,
      mime: item.getMimeType() || contentTypeFor(filename),
      size_bytes: item.getTotalBytes(),
      total_bytes: item.getTotalBytes() || null,
      received_bytes: item.getReceivedBytes(),
      sandbox_path: target,
      status: "downloading",
      created_at: now(),
      updated_at: now(),
    };
    this.downloads.push(download);
    this.emit({ type: "download_updated", download: clone(download) });
    const touch = (): void => {
      download.received_bytes = item.getReceivedBytes();
      download.total_bytes = item.getTotalBytes() || download.total_bytes;
      download.updated_at = now();
    };
    item.on("updated", (_event, state) => {
      touch();
      if (state === "interrupted") {
        download.status = "failed";
        this.emit({ type: "download_updated", download: clone(download) });
      }
    });
    item.once("done", (_event, state) => {
      touch();
      download.size_bytes = item.getReceivedBytes();
      download.status =
        state === "completed"
          ? "completed"
          : state === "cancelled"
            ? "cancelled"
            : "failed";
      download.updated_at = now();
      this.emit({ type: "download_updated", download: clone(download) });
    });
  }

  private onWillAttach(
    event: ElectronEvent,
    webPreferences: WebPreferences,
    params: Record<string, string>,
  ): void {
    const src = typeof params.src === "string" ? params.src : "";
    const match = ATTACH_MARKER_PATTERN.exec(src);
    const token = match?.[1];
    const pending = token ? this.pendingAttach.get(token) : undefined;
    const partition =
      typeof webPreferences.partition === "string"
        ? webPreferences.partition
        : "";
    if (
      !pending ||
      pending.expiresAt < now() ||
      pending.partition !== partition
    ) {
      event.preventDefault();
      return;
    }
    delete params.preload;
    delete webPreferences.preload;
    delete (webPreferences as Record<string, unknown>).preloadURL;
    delete (webPreferences as Record<string, unknown>).additionalArguments;
    webPreferences.partition = partition;
    webPreferences.nodeIntegration = false;
    webPreferences.nodeIntegrationInSubFrames = false;
    webPreferences.contextIsolation = true;
    webPreferences.sandbox = true;
    webPreferences.webSecurity = true;
    webPreferences.allowRunningInsecureContent = false;
    webPreferences.webviewTag = false;
    webPreferences.enableBlinkFeatures = "";
    webPreferences.disableBlinkFeatures = "";
    this.configureSession(partition);
  }

  private onDidAttach(guest: WebContents): void {
    if (guest.getType() !== "webview") {
      return;
    }
    const partition = this.partitionOfGuest(guest);
    if (!partition || !this.isKnownPartition(partition)) {
      try {
        guest.close();
      } catch {
        // Already gone.
      }
      return;
    }
    this.configureSession(partition);
    this.admittedGuests.add(guest.id);
  }

  private partitionOfGuest(guest: WebContents): string | null {
    const withSession = guest as WebContents & {
      session?: { storagePath?: string };
      partition?: string;
    };
    if (typeof withSession.partition === "string") {
      return withSession.partition;
    }
    // Electron does not expose the partition string directly; match the
    // session instance against registered and pending partitions.
    for (const partition of this.configuredPartitions) {
      if (electronSession.fromPartition(partition) === withSession.session) {
        return partition;
      }
    }
    for (const pending of this.pendingAttach.values()) {
      if (
        electronSession.fromPartition(pending.partition) === withSession.session
      ) {
        return pending.partition;
      }
    }
    return null;
  }

  private isKnownPartition(partition: string): boolean {
    if (this.configuredPartitions.has(partition)) {
      return true;
    }
    for (const pending of this.pendingAttach.values()) {
      if (pending.partition === partition) {
        return true;
      }
    }
    return false;
  }

  private requireSession(sessionId: string): BrowserSessionRecord {
    const session = this.sessions.find(
      (candidate) => candidate.session_id === sessionId,
    );
    if (!session || session.status === "closed") {
      throw new Error(`browser session \`${sessionId}\` was not found`);
    }
    return session;
  }

  private requireSpace(spaceId: string): BrowserSpaceRecord {
    const space = this.spaces.find(
      (candidate) => candidate.space_id === spaceId,
    );
    if (!space) {
      throw new Error(`browser space \`${spaceId}\` was not found`);
    }
    return space;
  }

  private ensureDefaultSpace(): BrowserSpaceRecord {
    const existing = this.spaces.find(
      (candidate) =>
        candidate.project_id === null && candidate.status !== "closed",
    );
    if (existing) {
      return existing;
    }
    return this.createSpaceRecord({ project_id: null, name: "Browser" });
  }

  private createSpaceRecord(request: {
    project_id?: string | null;
    name?: string;
  }): BrowserSpaceRecord {
    const ts = now();
    const space: BrowserSpaceRecord = {
      space_id: `space-${randomUUID()}`,
      project_id: request.project_id ?? null,
      name: request.name?.trim() || "Browser",
      profile_dir_name: `local-${randomUUID().slice(0, 8)}`,
      display_mode: "headful",
      policy: clone(DEFAULT_POLICY),
      status: "active",
      browser_version: "electron",
      pid: null,
      created_at: ts,
      updated_at: ts,
    };
    this.spaces.push(space);
    this.persist();
    return space;
  }

  private capabilities(): Record<string, unknown> {
    return {
      supports_browser: true,
      browser_engine: "electron",
      supports_native_browser_window: true,
      supports_browser_screencast: false,
      supports_browser_downloads: true,
      supports_browser_devtools: false,
      supports_cft_download: false,
    };
  }

  private updateSession(
    session: BrowserSessionRecord,
    patch: Partial<BrowserSessionRecord>,
    emit = true,
  ): BrowserSessionRecord {
    Object.assign(session, patch, { updated_at: now() });
    this.schedulePersist();
    if (emit) {
      this.emit({ type: "session_updated", session: clone(session) });
    }
    return session;
  }

  private attachPage(
    session: BrowserSessionRecord,
    guest: WebContents,
    requestedUrl: string,
  ): void {
    const previous = this.pages.get(session.session_id);
    if (previous && previous.guest.id !== guest.id) {
      this.pageSessionByWebContentsId.delete(previous.guest.id);
    }
    const page: PageRecord = {
      sessionId: session.session_id,
      guest,
      refs: new Map(),
      lastSnapshotId: null,
      zoomPercent: 100,
      listenersInstalled: true,
    };
    this.pages.set(session.session_id, page);
    this.pageSessionByWebContentsId.set(guest.id, session.session_id);

    guest.setWindowOpenHandler(({ url }) => {
      if (isAllowedNavigationUrl(url)) {
        void shell.openExternal(url);
      }
      return { action: "deny" };
    });
    guest.on("will-navigate", (event, url) => {
      if (!isAllowedNavigationUrl(url)) {
        event.preventDefault();
      }
    });
    const current = (): PageRecord | undefined =>
      this.pages.get(session.session_id);
    guest.on("did-start-loading", () => {
      if (current() !== page) return;
      this.updateSession(session, { loading: true, status: "active" });
    });
    guest.on("did-stop-loading", () => {
      if (current() !== page) return;
      this.refreshGuestMeta(page);
      this.updateSession(session, { loading: false, status: "active" });
    });
    const onNavigate = (): void => {
      if (current() !== page) return;
      this.refreshGuestMeta(page);
      this.updateSession(session, {
        loading: guest.isLoading(),
        status: guest.isLoading() ? "active" : session.status,
      });
    };
    guest.on("did-navigate", onNavigate);
    guest.on("did-navigate-in-page", onNavigate);
    guest.on("page-title-updated", (_event, title) => {
      if (current() !== page) return;
      this.updateSession(session, { title: title || session.title });
    });
    guest.on("page-favicon-updated", (_event, favicons) => {
      if (current() !== page) return;
      const favicon = Array.isArray(favicons) ? favicons[0] : undefined;
      if (favicon) {
        this.updateSession(session, { favicon_url: favicon });
      }
    });
    guest.on("render-process-gone", (_event, details) => {
      if (current() !== page) return;
      this.updateSession(session, {
        loading: false,
        status: "crashed",
        title: session.title,
      });
      void details;
    });
    guest.once("destroyed", () => {
      if (this.pages.get(session.session_id) === page) {
        this.pages.delete(session.session_id);
        this.pageSessionByWebContentsId.delete(guest.id);
        this.updateSession(session, { loading: false, status: "idle" });
      }
    });

    const targetUrl = isAllowedNavigationUrl(session.url)
      ? session.url
      : isAllowedNavigationUrl(requestedUrl)
        ? requestedUrl
        : "about:blank";
    if (targetUrl !== "about:blank") {
      void guest.loadURL(targetUrl).catch(() => {
        if (current() === page) {
          this.updateSession(session, { loading: false, status: "idle" });
        }
      });
    }
    if (page.zoomPercent !== 100) {
      guest.setZoomFactor(page.zoomPercent / 100);
    }
  }

  private refreshGuestMeta(page: PageRecord): void {
    const session = this.sessions.find(
      (candidate) => candidate.session_id === page.sessionId,
    );
    if (!session) {
      return;
    }
    const guest = page.guest;
    if (guest.isDestroyed()) {
      return;
    }
    const url = guest.getURL();
    const title = guest.getTitle();
    const patch: Partial<BrowserSessionRecord> = {};
    if (url && isAllowedNavigationUrl(url) && url !== session.url) {
      patch.url = url;
    }
    if (title && title !== session.title) {
      patch.title = title;
    }
    if (Object.keys(patch).length > 0) {
      Object.assign(session, patch, { updated_at: now() });
      this.schedulePersist();
    }
  }

  private async debuggerFor(page: PageRecord): Promise<Debugger> {
    const dbg = page.guest.debugger;
    if (!dbg.isAttached()) {
      try {
        dbg.attach("1.3");
      } catch {
        throw new Error(
          "Could not attach browser debugger; DevTools may already be open for this tab.",
        );
      }
    }
    return dbg;
  }

  private async evaluate<T>(
    page: PageRecord,
    expression: string,
    awaitPromise = false,
  ): Promise<T> {
    const dbg = await this.debuggerFor(page);
    const result = (await dbg.sendCommand("Runtime.evaluate", {
      expression,
      returnByValue: true,
      awaitPromise,
    })) as {
      exceptionDetails?: {
        text?: string;
        exception?: { description?: string };
      };
      result?: { value?: T };
    };
    if (result.exceptionDetails) {
      throw new Error(
        result.exceptionDetails.exception?.description ||
          result.exceptionDetails.text ||
          "page evaluation failed",
      );
    }
    return result.result?.value as T;
  }

  private pageFor(sessionId: string): PageRecord | undefined {
    return this.pages.get(sessionId);
  }

  /** Wait briefly for the renderer to mount and register the session's webview guest. */
  private async waitForPage(
    sessionId: string,
    timeoutMs = 8_000,
  ): Promise<PageRecord | undefined> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const page = this.pageFor(sessionId);
      if (page && !page.guest.isDestroyed()) {
        return page;
      }
      if (Date.now() >= deadline) {
        return page;
      }
      await new Promise((resolve) => setTimeout(resolve, 40));
    }
  }

  private async evaluateGrabExpression(
    sessionId: string,
    payload: Record<string, unknown>,
  ): Promise<{ page: PageRecord; raw: string }> {
    const expression =
      typeof payload.expression === "string" ? payload.expression.trim() : "";
    if (!expression) {
      throw new Error("grab script expression is required");
    }
    const x = typeof payload.x === "number" ? payload.x : Number.NaN;
    const y = typeof payload.y === "number" ? payload.y : Number.NaN;
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      throw new Error("grab coordinates must be finite numbers");
    }
    this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!page || page.guest.isDestroyed()) {
      throw new Error("browser page is not mounted yet");
    }
    const raw = await this.evaluate<unknown>(page, expression);
    if (typeof raw !== "string") {
      throw new Error("grab script returned a non-string result");
    }
    return { page, raw };
  }

  private async captureGrabClip(
    page: PageRecord,
    raw: string,
  ): Promise<string | null> {
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return null;
    }
    if (!parsed || typeof parsed !== "object") {
      return null;
    }
    const record = parsed as Record<string, unknown>;
    if (record.found !== true) {
      return null;
    }
    const clipValue = record.clip;
    if (!clipValue || typeof clipValue !== "object") {
      return null;
    }
    const clip = clipValue as Record<string, unknown>;
    const { x, y, width, height } = clip;
    if (
      typeof x !== "number" ||
      !Number.isFinite(x) ||
      x < 0 ||
      typeof y !== "number" ||
      !Number.isFinite(y) ||
      y < 0 ||
      typeof width !== "number" ||
      !Number.isFinite(width) ||
      width <= 0 ||
      typeof height !== "number" ||
      !Number.isFinite(height) ||
      height <= 0
    ) {
      return null;
    }
    const clamp = (value: number): number => Math.min(4096, Math.max(1, value));
    const dbg = await this.debuggerFor(page);
    const result = (await dbg.sendCommand("Page.captureScreenshot", {
      format: "png",
      fromSurface: true,
      captureBeyondViewport: true,
      clip: {
        x,
        y,
        width: clamp(width),
        height: clamp(height),
        scale: 1,
      },
    })) as { data?: unknown };
    return typeof result.data === "string" && result.data.length > 0
      ? result.data
      : null;
  }

  private async resolvePoint(
    sessionId: string,
    payload: Record<string, unknown>,
  ): Promise<{ x: number; y: number }> {
    const x = typeof payload.x === "number" ? payload.x : null;
    const y = typeof payload.y === "number" ? payload.y : null;
    if (x !== null && y !== null) {
      return { x, y };
    }
    const ref = typeof payload.ref === "string" ? payload.ref : "";
    const page = this.pageFor(sessionId);
    const point = ref ? page?.refs.get(ref) : undefined;
    if (!point) {
      throw new Error("browser action target is missing or stale");
    }
    return point;
  }

  private async navigate(
    sessionId: string,
    request: unknown,
  ): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const raw =
      typeof request === "string"
        ? request
        : String((request as { url?: unknown } | null)?.url ?? "");
    const url = resolveLocalUrl(raw);
    if (!isAllowedNavigationUrl(url)) {
      throw new Error("only http(s) and about:blank URLs are allowed");
    }
    this.updateSession(session, {
      url,
      title: "",
      loading: true,
      status: "active",
    });
    const page = this.pageFor(sessionId);
    if (page && !page.guest.isDestroyed()) {
      await page.guest.loadURL(url).catch(() => undefined);
    }
    return { session: clone(session), snapshot: null, navigation_error: null };
  }

  private history(sessionId: string): Record<string, unknown> {
    this.requireSession(sessionId);
    const page = this.pageFor(sessionId);
    if (!page || page.guest.isDestroyed()) {
      return { can_go_back: false, can_go_forward: false, zoom_percent: 100 };
    }
    const history = page.guest.navigationHistory;
    return {
      can_go_back: history.canGoBack(),
      can_go_forward: history.canGoForward(),
      zoom_percent: Math.round(page.guest.getZoomFactor() * 100),
    };
  }

  private async snapshot(sessionId: string): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!page || page.guest.isDestroyed()) {
      throw new Error("browser page is not mounted yet");
    }
    const expression = `(() => {
      const selector = 'a[href],button,input,select,textarea,[role="button"],[role="link"],[contenteditable="true"],summary';
      const elements = Array.from(document.querySelectorAll(selector)).slice(0, 200);
      const nodes = elements.map((el, index) => {
        const rect = el.getBoundingClientRect();
        const tag = el.tagName.toLowerCase();
        const role = el.getAttribute('role') || (tag === 'a' ? 'link' : tag === 'button' ? 'button' : tag === 'input' ? (el.getAttribute('type') || 'textbox') : tag === 'textarea' ? 'textbox' : tag === 'select' ? 'combobox' : tag);
        const label = el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.innerText || el.value || el.getAttribute('title') || '';
        return {
          ref: 'e' + (index + 1),
          tag,
          role,
          name: String(label).trim().replace(/\\s+/g, ' ').slice(0, 240),
          url: el.getAttribute('href') || null,
          x: rect.left + rect.width / 2,
          y: rect.top + rect.height / 2,
          width: rect.width,
          height: rect.height,
          visible: rect.width > 0 && rect.height > 0,
          interactive: !el.disabled,
          disabled: Boolean(el.disabled),
        };
      }).filter((node) => node.visible);
      return {
        url: location.href,
        title: document.title,
        text: (document.body?.innerText || '').slice(0, 4000),
        nodes,
      };
    })()`;
    const data = await this.evaluate<{
      url: string;
      title: string;
      text: string;
      nodes: Array<{
        ref: string;
        tag: string;
        role: string;
        name: string;
        url: string | null;
        x: number;
        y: number;
        width: number;
        height: number;
        visible: boolean;
        interactive: boolean;
        disabled: boolean;
      }>;
    }>(page, expression);
    page.refs.clear();
    const nodes = data.nodes.map((node) => {
      page.refs.set(node.ref, { x: node.x, y: node.y });
      return {
        ref: node.ref,
        frame_id: "main",
        backend_node_id: null,
        role: node.role,
        name: node.name,
        value: null,
        url: node.url,
        x: node.x,
        y: node.y,
        width: node.width,
        height: node.height,
        visible: node.visible,
        interactive: node.interactive,
        disabled: node.disabled,
      };
    });
    const snapshotId = randomUUID();
    page.lastSnapshotId = snapshotId;
    this.updateSession(session, {
      last_snapshot_id: snapshotId,
      url: data.url || session.url,
      title: data.title || session.title,
    });
    const snapshot = {
      snapshot_id: snapshotId,
      session_id: session.session_id,
      generation: (page as PageRecord & { generation?: number }).generation
        ? ((page as PageRecord & { generation?: number }).generation ?? 0) + 1
        : 1,
      url: data.url,
      title: data.title,
      format: "ax_tree",
      nodes,
      node_count: nodes.length,
      text_excerpt: data.text,
      text_truncated: data.text.length >= 4000,
      screenshot_blob_sha256: null,
      captured_at: now(),
      diff: null,
    };
    return { snapshot };
  }

  private async act(
    sessionId: string,
    request: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!page || page.guest.isDestroyed()) {
      throw new Error("browser page is not mounted yet");
    }
    const kind = String(request.kind ?? "");
    const started = now();
    let facts: string[] = [];
    try {
      switch (kind) {
        case "navigate":
          return this.navigate(sessionId, { url: request.url ?? "" });
        case "back":
        case "forward": {
          const history = page.guest.navigationHistory;
          if (kind === "back" && history.canGoBack()) {
            history.goBack();
          } else if (kind === "forward" && history.canGoForward()) {
            history.goForward();
          }
          facts = [`history ${kind}`];
          break;
        }
        case "reload": {
          page.guest.reload();
          facts = ["reloaded page"];
          break;
        }
        case "click":
        case "dblclick": {
          const point = await this.resolvePoint(sessionId, request);
          const button = String(request.button ?? "left");
          const count = kind === "dblclick" ? 2 : 1;
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand("Input.dispatchMouseEvent", {
            type: "mouseMoved",
            x: point.x,
            y: point.y,
          });
          for (let clickCount = 1; clickCount <= count; clickCount += 1) {
            await dbg.sendCommand("Input.dispatchMouseEvent", {
              type: "mousePressed",
              x: point.x,
              y: point.y,
              button,
              buttons: 1,
              clickCount,
            });
            await dbg.sendCommand("Input.dispatchMouseEvent", {
              type: "mouseReleased",
              x: point.x,
              y: point.y,
              button,
              buttons: 0,
              clickCount,
            });
          }
          facts = [`clicked at ${point.x},${point.y}`];
          break;
        }
        case "hover": {
          const point = await this.resolvePoint(sessionId, request);
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand("Input.dispatchMouseEvent", {
            type: "mouseMoved",
            x: point.x,
            y: point.y,
          });
          facts = [`hovered at ${point.x},${point.y}`];
          break;
        }
        case "scroll": {
          const point = await this.resolvePoint(sessionId, request);
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand("Input.dispatchMouseEvent", {
            type: "mouseWheel",
            x: point.x,
            y: point.y,
            deltaX: Number(request.delta_x ?? 0),
            deltaY: Number(request.delta_y ?? 0),
          });
          facts = ["scrolled page"];
          break;
        }
        case "type": {
          const text = String(request.text ?? "");
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand("Input.insertText", { text });
          facts = ["inserted text"];
          break;
        }
        case "press": {
          const key = String(request.key ?? "");
          if (!key) {
            throw new Error("press requires a key");
          }
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand(
            "Input.dispatchKeyEvent",
            keyPayload(key, request.modifiers, "keyDown"),
          );
          await dbg.sendCommand(
            "Input.dispatchKeyEvent",
            keyPayload(key, request.modifiers, "keyUp"),
          );
          facts = [`pressed ${key}`];
          break;
        }
        case "script_evaluate": {
          const text = String(request.text ?? "");
          const value = await this.evaluate<unknown>(page, text, true);
          facts = [`script_result: ${JSON.stringify(value)}`];
          break;
        }
        case "wait": {
          const ms = Math.max(
            0,
            Math.min(30_000, Number(request.wait_ms ?? 0)),
          );
          if (ms > 0) {
            await new Promise((resolve) => setTimeout(resolve, ms));
          }
          facts = [`waited ${ms}ms`];
          break;
        }
        default:
          throw new Error(`browser action \`${kind}\` is not supported yet`);
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(message);
    }
    this.refreshGuestMeta(page);
    const finalUrl = page.guest.getURL() || session.url;
    return {
      action: makeAction(
        session,
        kind,
        JSON.stringify(request),
        finalUrl,
        facts,
      ),
      snapshot: null,
      effects: {
        url: finalUrl,
        title: session.title,
        http_status: null,
        auth_notice: null,
        console_errors: [],
        new_downloads: [],
        settled: true,
      },
      started_at: started,
    };
  }

  private async screenshot(
    sessionId: string,
  ): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!page || page.guest.isDestroyed()) {
      throw new Error("browser page is not mounted yet");
    }
    const image = await page.guest.capturePage();
    const size = image.getSize();
    const bytes = image.toPNG();
    const sha = createHash("sha256").update(bytes).digest("hex");
    this.screenshots.set(sha, { bytes, mime: "image/png" });
    return {
      blob_sha256: sha,
      mime: "image/png",
      width: size.width,
      height: size.height,
      action: makeAction(
        session,
        "screenshot",
        "viewport",
        page.guest.getURL() || session.url,
        ["captured page screenshot"],
      ),
    };
  }

  private async find(
    sessionId: string,
    request: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    this.requireSession(sessionId);
    const page = this.pageFor(sessionId);
    if (!page || page.guest.isDestroyed()) {
      return { matches_count: 0, active_match_ordinal: 0 };
    }
    const text = String(request.text ?? "");
    if (!text) {
      page.guest.stopFindInPage("clearSelection");
      return { matches_count: 0, active_match_ordinal: 0 };
    }
    return await new Promise((resolve) => {
      const timer = setTimeout(() => {
        page.guest.removeListener("found-in-page", onFound);
        resolve({ matches_count: 0, active_match_ordinal: 0 });
      }, 1000);
      const onFound = (
        _event: ElectronEvent,
        result: { matches: number; activeMatchOrdinal: number },
      ): void => {
        clearTimeout(timer);
        page.guest.removeListener("found-in-page", onFound);
        resolve({
          matches_count: result.matches,
          active_match_ordinal: result.activeMatchOrdinal,
        });
      };
      page.guest.on("found-in-page", onFound);
      page.guest.findInPage(text, {
        forward: request.forward !== false,
        findNext: request.find_next === true,
      });
    });
  }

  private async setViewport(
    sessionId: string,
    request: Record<string, unknown>,
  ): Promise<void> {
    this.requireSession(sessionId);
    const page = this.pageFor(sessionId);
    if (!page || page.guest.isDestroyed()) {
      return;
    }
    const dbg = await this.debuggerFor(page);
    const width = Number(request.width ?? 0);
    const height = Number(request.height ?? 0);
    if (
      !Number.isFinite(width) ||
      !Number.isFinite(height) ||
      width <= 0 ||
      height <= 0
    ) {
      await dbg.sendCommand("Emulation.clearDeviceMetricsOverride", {});
      return;
    }
    const scale = Math.max(1, Number(request.dpr_x100 ?? 100)) / 100;
    await dbg.sendCommand("Emulation.setDeviceMetricsOverride", {
      width: Math.round(width),
      height: Math.round(height),
      deviceScaleFactor: scale,
      mobile: request.mobile === true,
    });
  }

  private async setAppearance(
    sessionId: string,
    request: Record<string, unknown>,
  ): Promise<void> {
    this.requireSession(sessionId);
    const page = this.pageFor(sessionId);
    if (!page || page.guest.isDestroyed()) {
      return;
    }
    const dbg = await this.debuggerFor(page);
    const mode = String(request.mode ?? "system");
    const features =
      mode === "dark" || mode === "light"
        ? [{ name: "prefers-color-scheme", value: mode }]
        : [];
    await dbg.sendCommand("Emulation.setEmulatedMedia", { features });
  }

  private leaseFor(sessionId: string): ControlLeaseRecord | null {
    return this.leases.get(sessionId) ?? null;
  }

  private setLease(
    sessionId: string,
    owner: "human" | "agent" | null,
  ): ControlLeaseRecord | null {
    this.requireSession(sessionId);
    if (owner === null) {
      const current = this.leases.get(sessionId);
      if (current) {
        current.status = "released";
        current.updated_at = now();
        this.emit({
          type: "lease_changed",
          session_id: sessionId,
          lease: clone(current),
        });
      }
      return null;
    }
    const current = this.leases.get(sessionId);
    const ts = now();
    const lease: ControlLeaseRecord = {
      session_id: sessionId,
      lease_id: current?.lease_id ?? randomUUID(),
      owner_kind: owner,
      owner_id: "local-human",
      fencing_token: (current?.fencing_token ?? 0) + 1,
      status: "active",
      acquired_at: current?.acquired_at ?? ts,
      expires_at: ts + 24 * 60 * 60 * 1000,
      updated_at: ts,
    };
    this.leases.set(sessionId, lease);
    this.emit({
      type: "lease_changed",
      session_id: sessionId,
      lease: clone(lease),
    });
    return lease;
  }

  /** IPC entry point used by the sandboxed preload bridge. */
  async call(
    action: string,
    payload: Record<string, unknown> = {},
  ): Promise<unknown> {
    switch (action) {
      case "runtimeStatus":
        return {
          status: "ready",
          capabilities: this.capabilities(),
          progress: null,
        };
      case "prepareRuntime":
        return {
          status: "ready",
          capabilities: this.capabilities(),
          progress: null,
        };
      case "ensureSpace": {
        const rawSpace =
          payload.space && typeof payload.space === "object"
            ? (payload.space as Record<string, unknown>)
            : payload;
        const spaceId = String(rawSpace.space_id ?? rawSpace.spaceId ?? "");
        if (!spaceId) {
          throw new Error("browser space id is required");
        }
        return { space: clone(this.ensureSpaceRecord(spaceId, rawSpace)) };
      }
      case "stopSpace": {
        const spaceId = String(payload.spaceId ?? payload.space_id ?? "");
        for (const space of this.spaces) {
          if (space.space_id === spaceId) {
            space.status = "closed";
            space.updated_at = now();
          }
        }
        for (const session of this.sessions) {
          if (session.space_id === spaceId) {
            session.status = "closed";
            session.loading = false;
            session.updated_at = now();
          }
        }
        this.schedulePersist();
        return null;
      }
      case "ensureSession": {
        return { session: clone(this.ensureSessionRecord(payload)) };
      }
      case "events": {
        const since = Number(payload.since ?? 0);
        const events = this.bridgeEvents.filter((entry) => entry.seq > since);
        return {
          events: clone(events.map((entry) => entry.event)),
          next_seq: this.bridgeEventSeq,
        };
      }
      case "setUserAgent": {
        const sessionId = String(payload.sessionId ?? "");
        this.requireSession(sessionId);
        const page = this.pageFor(sessionId);
        const userAgent = String(payload.userAgent ?? "");
        if (page && !page.guest.isDestroyed() && userAgent) {
          page.guest.setUserAgent(userAgent);
        }
        return null;
      }
      case "setMuted": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.requireSession(sessionId);
        const muted = payload.muted === true;
        const page = this.pageFor(sessionId);
        if (page && !page.guest.isDestroyed()) {
          page.guest.setAudioMuted(muted);
        }
        this.updateSession(session, { muted });
        return null;
      }
      case "listSpaces": {
        const projectId =
          typeof payload.projectId === "string" ? payload.projectId : null;
        const spaces =
          projectId === null
            ? this.spaces
            : this.spaces.filter((space) => space.project_id === projectId);
        return { spaces: clone(spaces) };
      }
      case "createSpace": {
        const space = this.createSpaceRecord({
          project_id:
            typeof payload.project_id === "string" ? payload.project_id : null,
          name: typeof payload.name === "string" ? payload.name : "Browser",
        });
        return { space: clone(space) };
      }
      case "ensureProjectSpace": {
        const projectId =
          typeof payload.project_id === "string" ? payload.project_id : null;
        let space = this.spaces.find(
          (candidate) =>
            candidate.project_id === projectId && candidate.status !== "closed",
        );
        if (!space) {
          space = this.createSpaceRecord({
            project_id: projectId,
            name: typeof payload.name === "string" ? payload.name : "Browser",
          });
        }
        return { space: clone(space) };
      }
      case "deleteSpace": {
        const spaceId = String(payload.spaceId ?? payload.space_id ?? "");
        this.spaces = this.spaces.filter((space) => space.space_id !== spaceId);
        this.sessions = this.sessions.filter(
          (session) => session.space_id !== spaceId,
        );
        this.schedulePersist();
        return null;
      }
      case "listSessions":
        return {
          sessions: clone(
            this.sessions.filter((session) => session.status !== "closed"),
          ),
        };
      case "openSession": {
        const requestedSpace =
          typeof payload.space_id === "string" ? payload.space_id : null;
        const space = requestedSpace
          ? this.requireSpace(requestedSpace)
          : this.ensureDefaultSpace();
        const url = resolveLocalUrl(String(payload.url ?? "about:blank"));
        const ts = now();
        const session: BrowserSessionRecord = {
          session_id: `session-${randomUUID()}`,
          space_id: space.space_id,
          thread_id:
            typeof payload.thread_id === "string" ? payload.thread_id : null,
          target_id: null,
          url,
          title: "",
          favicon_url: null,
          muted: false,
          loading: url !== "about:blank",
          status: "active",
          last_snapshot_id: null,
          created_at: ts,
          updated_at: ts,
        };
        this.sessions.push(session);
        this.persist();
        return { session: clone(session) };
      }
      case "closeSession": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.sessions.find(
          (candidate) => candidate.session_id === sessionId,
        );
        if (session) {
          this.updateSession(session, { status: "closed", loading: false });
        }
        const page = this.pageFor(sessionId);
        if (page) {
          this.pages.delete(sessionId);
          this.pageSessionByWebContentsId.delete(page.guest.id);
        }
        this.leases.delete(sessionId);
        this.persist();
        return null;
      }
      case "prepareSurface": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.ensureSessionRecord({
          ...payload,
          sessionId,
        });
        const partition = this.partitionForSpace(session.space_id);
        this.configureSession(partition);
        const token = randomUUID();
        const markerUrl = `data:text/html,braid-browser-attach-${token}`;
        const pendingEntry = {
          sessionId,
          partition,
          expiresAt: now() + 60_000,
        };
        this.pendingAttach.set(token, pendingEntry);
        const expiry = setTimeout(() => {
          if (this.pendingAttach.get(token) === pendingEntry) {
            this.pendingAttach.delete(token);
          }
        }, 65_000);
        expiry.unref?.();
        return { session: clone(session), partition, markerUrl };
      }
      case "registerGuest": {
        const sessionId = String(payload.sessionId ?? "");
        const webContentsId = Number(payload.webContentsId ?? 0);
        const session = this.requireSession(sessionId);
        const guest = webContents.fromId(webContentsId);
        if (
          !guest ||
          guest.isDestroyed() ||
          guest.getType() !== "webview" ||
          !this.admittedGuests.has(guest.id)
        ) {
          throw new Error(
            "browser guest was not admitted by the webview policy",
          );
        }
        const partition = this.partitionForSpace(session.space_id);
        this.configureSession(partition);
        this.attachPage(
          session,
          guest,
          typeof payload.initialUrl === "string"
            ? payload.initialUrl
            : session.url,
        );
        return { session: clone(session) };
      }
      case "unregisterGuest": {
        const sessionId = String(payload.sessionId ?? "");
        const webContentsId = Number(payload.webContentsId ?? 0);
        const page = this.pageFor(sessionId);
        if (page && (webContentsId === 0 || page.guest.id === webContentsId)) {
          this.pages.delete(sessionId);
          this.pageSessionByWebContentsId.delete(page.guest.id);
        }
        return null;
      }
      case "navigate": {
        const sessionId = String(payload.sessionId ?? "");
        return this.navigate(sessionId, payload.request ?? payload);
      }
      case "back":
      case "forward": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.requireSession(sessionId);
        const page = this.pageFor(sessionId);
        if (page && !page.guest.isDestroyed()) {
          const history = page.guest.navigationHistory;
          if (payload.action === "forward") {
            if (history.canGoForward()) history.goForward();
          } else if (history.canGoBack()) {
            history.goBack();
          }
        }
        return {
          session: clone(session),
          snapshot: null,
          navigation_error: null,
        };
      }
      case "reload": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.requireSession(sessionId);
        const page = this.pageFor(sessionId);
        if (page && !page.guest.isDestroyed()) {
          if (payload.ignoreCache === true) {
            page.guest.reloadIgnoringCache();
          } else {
            page.guest.reload();
          }
        }
        this.updateSession(session, { loading: true });
        return {
          session: clone(session),
          snapshot: null,
          navigation_error: null,
        };
      }
      case "stop": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.requireSession(sessionId);
        const page = this.pageFor(sessionId);
        if (page && !page.guest.isDestroyed()) {
          page.guest.stop();
        }
        this.updateSession(session, { loading: false });
        return null;
      }
      case "history":
        return this.history(String(payload.sessionId ?? ""));
      case "lease": {
        const sessionId = String(payload.sessionId ?? "");
        this.requireSession(sessionId);
        return {
          session_id: sessionId,
          lease: clone(this.leaseFor(sessionId)),
        };
      }
      case "takeover": {
        const sessionId = String(payload.sessionId ?? "");
        const lease = this.setLease(sessionId, "human");
        return { session_id: sessionId, lease: clone(lease) };
      }
      case "releaseControl": {
        const sessionId = String(payload.sessionId ?? "");
        const lease = this.setLease(sessionId, null);
        return { session_id: sessionId, lease: clone(lease) };
      }
      case "getApprovals":
        return { approvals: [] };
      case "respondApproval":
        throw new Error(
          "browser approvals are not implemented in the Electron browser yet",
        );
      case "listSubagents":
        return { runs: [] };
      case "startSubagent":
      case "messageSubagent":
      case "stopSubagent":
        throw new Error(
          "browser subagents are not implemented in the Electron browser yet",
        );
      case "listDownloads":
        return {
          downloads: clone(
            this.downloads.filter(
              (download) =>
                !payload.sessionId ||
                download.session_id === String(payload.sessionId),
            ),
          ),
        };
      case "cancelDownload": {
        const downloadId = String(payload.downloadId ?? "");
        const download = this.downloads.find(
          (candidate) => candidate.download_id === downloadId,
        );
        if (download) {
          download.status = "cancelled";
          download.updated_at = now();
          this.emit({ type: "download_updated", download: clone(download) });
        }
        return { download: clone(download) };
      }
      case "listUploads":
        return { files: [] };
      case "stageUpload":
      case "submitUpload":
        throw new Error(
          "browser uploads are not implemented in the Electron browser yet",
        );
      case "listAudit":
        return { actions: [] };
      case "network":
        return { entries: [], console: [] };
      case "clearConsole":
        return null;
      case "listVisits":
        return { visits: [] };
      case "deleteVisit":
      case "restoreVisits":
        return { visits: [] };
      case "listLocalServers":
        return { servers: [] };
      case "allowLocalServer": {
        const spaceId = String(payload.spaceId ?? "");
        return { space: clone(this.requireSpace(spaceId)) };
      }
      case "screenshot":
        return this.screenshot(String(payload.sessionId ?? ""));
      case "fetchScreenshot": {
        const sha = String(payload.sha256 ?? "");
        const shot = this.screenshots.get(sha);
        if (!shot) {
          throw new Error("screenshot blob was not found");
        }
        return { base64: shot.bytes.toString("base64"), mime: shot.mime };
      }
      case "snapshot":
        return this.snapshot(String(payload.sessionId ?? ""));
      case "act":
        return this.act(
          String(payload.sessionId ?? ""),
          (payload.request ?? {}) as Record<string, unknown>,
        );
      case "find":
        return this.find(
          String(payload.sessionId ?? ""),
          (payload.request ?? {}) as Record<string, unknown>,
        );
      case "setZoom": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.requireSession(sessionId);
        const desired = Math.max(
          25,
          Math.min(300, Number(payload.percent ?? 100)),
        );
        const page = this.pageFor(sessionId);
        if (page && !page.guest.isDestroyed()) {
          page.zoomPercent = desired;
          page.guest.setZoomFactor(desired / 100);
        }
        return { session_id: session.session_id, zoom_percent: desired };
      }
      case "setViewport":
        await this.setViewport(
          String(payload.sessionId ?? ""),
          (payload.request ?? {}) as Record<string, unknown>,
        );
        return null;
      case "setAppearance":
        await this.setAppearance(
          String(payload.sessionId ?? ""),
          (payload.request ?? {}) as Record<string, unknown>,
        );
        return null;
      case "trustLocalCertificate":
        return {
          session: clone(this.requireSession(String(payload.sessionId ?? ""))),
          snapshot: null,
          navigation_error: null,
        };
      case "restoreSession": {
        const sessionId = String(payload.sessionId ?? "");
        const session = this.ensureSessionRecord({
          ...payload,
          sessionId,
        });
        this.updateSession(session, { status: "active", loading: false });
        return { session: clone(session) };
      }
      case "grabHover": {
        const sessionId = String(payload.sessionId ?? "");
        const { raw } = await this.evaluateGrabExpression(sessionId, payload);
        return { raw };
      }
      case "grabElement": {
        const sessionId = String(payload.sessionId ?? "");
        const { page, raw } = await this.evaluateGrabExpression(
          sessionId,
          payload,
        );
        let pngBase64: string | null = null;
        if (payload.includeScreenshot === true) {
          pngBase64 = await this.captureGrabClip(page, raw);
        }
        return { raw, pngBase64 };
      }
      case "respondPrompt":
        return null;
      case "listPrompts":
        return { prompts: [] };
      case "sweepMemorySaver":
        return [];
      default:
        throw new Error(`unknown desktop browser action \`${action}\``);
    }
  }
}
