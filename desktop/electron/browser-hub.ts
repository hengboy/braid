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
  last_error?: BrowserNavigationErrorPayload | null;
  created_at: number;
  updated_at: number;
};

export type BrowserNavigationErrorPayload = {
  kind:
    | "connection_refused"
    | "dns_failed"
    | "timed_out"
    | "cert_invalid"
    | "offline"
    | "connection_reset"
    | "blocked"
    | "other";
  url: string;
  error_code: string;
  message: string;
  can_proceed_unsafe: boolean;
  auto_retry_eligible: boolean;
  occurred_at: number;
};

export type BrowserNetworkEntryPayload = {
  request_id: string;
  session_id: string;
  url: string;
  method: string;
  resource_type: string;
  status: number | null;
  status_text: string | null;
  mime_type: string | null;
  started_at: number;
  duration_ms: number | null;
  failed: boolean;
  failure_reason: string | null;
  redacted_headers: Record<string, string>;
};

export type BrowserConsoleEntryPayload = {
  entry_id: string;
  session_id: string;
  level: "debug" | "info" | "warning" | "error";
  text: string;
  url: string | null;
  line: number | null;
  column: number | null;
  timestamp: number;
};

type PendingNetworkRequest = {
  request_id: string;
  url: string;
  method: string;
  resource_type: string;
  started_at: number;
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

type PageRef = {
  x: number;
  y: number;
  width: number;
  height: number;
};

type PageRecord = {
  sessionId: string;
  guest: WebContents;
  refs: Map<string, PageRef>;
  lastSnapshotId: string | null;
  generation: number;
  zoomPercent: number;
  listenersInstalled: boolean;
  lastError: BrowserNavigationErrorPayload | null;
  cursor: { x: number; y: number } | null;
  debuggerBound: boolean;
  loadWaiters: Array<() => void>;
  manualZoom: boolean;
  fitWidth: boolean;
  emulatedViewport: boolean;
  autoFitScale: number;
  autoFitTimer: ReturnType<typeof setTimeout> | null;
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
  if (type === "keyDown" && key === "Enter" && (mask & (1 | 2 | 4)) === 0) {
    payload.text = "\r";
    payload.unmodifiedText = "\r";
  }
  return payload;
}

const CHROMIUM_ERROR_NAMES: Record<number, string> = {
  [-2]: "ERR_FAILED",
  [-3]: "ERR_ABORTED",
  [-7]: "ERR_TIMED_OUT",
  [-20]: "ERR_BLOCKED_BY_CLIENT",
  [-21]: "ERR_NETWORK_CHANGED",
  [-27]: "ERR_BLOCKED_BY_RESPONSE",
  [-100]: "ERR_CONNECTION_CLOSED",
  [-101]: "ERR_CONNECTION_RESET",
  [-102]: "ERR_CONNECTION_REFUSED",
  [-104]: "ERR_CONNECTION_FAILED",
  [-105]: "ERR_NAME_NOT_RESOLVED",
  [-106]: "ERR_INTERNET_DISCONNECTED",
  [-109]: "ERR_ADDRESS_UNREACHABLE",
  [-118]: "ERR_CONNECTION_TIMED_OUT",
  [-137]: "ERR_NAME_RESOLUTION_FAILED",
  [-200]: "ERR_CERT_COMMON_NAME_INVALID",
  [-201]: "ERR_CERT_DATE_INVALID",
  [-202]: "ERR_CERT_AUTHORITY_INVALID",
  [-203]: "ERR_CERT_CONTAINS_ERRORS",
  [-204]: "ERR_CERT_NO_REVOCATION_MECHANISM",
  [-207]: "ERR_CERT_UNABLE_TO_CHECK_REVOCATION",
  [-208]: "ERR_CERT_REVOKED",
  [-210]: "ERR_CERT_INVALID",
  [-211]: "ERR_CERT_WEAK_SIGNATURE_ALGORITHM",
  [-212]: "ERR_CERT_NON_UNIQUE_NAME",
  [-213]: "ERR_CERT_WEAK_KEY",
  [-214]: "ERR_CERT_NAME_CONSTRAINT_VIOLATION",
  [-215]: "ERR_CERT_VALIDITY_TOO_LONG",
  [-216]: "ERR_CERT_SYMANTEC_LEGACY",
  [-324]: "ERR_EMPTY_RESPONSE",
};

export function classifyNavigationErrorCode(
  errorCode: number,
  errorName: string,
): BrowserNavigationErrorPayload["kind"] {
  const name = errorName.toUpperCase();
  if (name.includes("CERT_") || (errorCode <= -200 && errorCode >= -299)) {
    return "cert_invalid";
  }
  if (
    errorCode === -105 ||
    errorCode === -137 ||
    name.includes("NAME_NOT_RESOLVED") ||
    name.includes("NAME_RESOLUTION_FAILED")
  ) {
    return "dns_failed";
  }
  if (errorCode === -102 || name.includes("CONNECTION_REFUSED")) {
    return "connection_refused";
  }
  if (errorCode === -7 || errorCode === -118 || name.includes("TIMED_OUT")) {
    return "timed_out";
  }
  if (errorCode === -106 || name.includes("INTERNET_DISCONNECTED")) {
    return "offline";
  }
  if (
    errorCode === -100 ||
    errorCode === -101 ||
    errorCode === -104 ||
    errorCode === -324 ||
    name.includes("CONNECTION_RESET") ||
    name.includes("CONNECTION_CLOSED") ||
    name.includes("CONNECTION_FAILED") ||
    name.includes("EMPTY_RESPONSE")
  ) {
    return "connection_reset";
  }
  if (errorCode === -20 || errorCode === -27 || name.includes("BLOCKED_BY")) {
    return "blocked";
  }
  return "other";
}

export function mapNavigationError(
  errorCode: number,
  errorDescription: string,
  url: string,
  occurredAt = now(),
): BrowserNavigationErrorPayload {
  const description = String(errorDescription ?? "").trim();
  const cleaned = description.replace(/^net::/, "").trim();
  const fromDescription = /^[A-Z][A-Z0-9_]+$/.test(cleaned) ? cleaned : "";
  const errorName =
    fromDescription ||
    CHROMIUM_ERROR_NAMES[errorCode] ||
    `ERR_${Math.abs(errorCode)}`;
  const kind = classifyNavigationErrorCode(errorCode, errorName);
  return {
    kind,
    url,
    error_code: errorName,
    message: description
      ? `${errorName} (${errorCode}): ${description}`
      : `${errorName} (${errorCode})`,
    can_proceed_unsafe: false,
    auto_retry_eligible: [
      "connection_refused",
      "dns_failed",
      "timed_out",
      "offline",
      "connection_reset",
      "blocked",
    ].includes(kind),
    occurred_at: occurredAt,
  };
}

export function parseLoadUrlError(
  error: unknown,
  url: string,
): BrowserNavigationErrorPayload {
  const message = error instanceof Error ? error.message : String(error ?? "");
  const match = /(?:net::)?([A-Z][A-Z0-9_]+)\s*\((-?\d+)\)/.exec(message);
  if (match) {
    const code = Number.parseInt(match[2], 10);
    return mapNavigationError(code, match[1], url);
  }
  const nameMatch = /(?:net::)?(ERR_[A-Z0-9_]+)/.exec(message);
  if (nameMatch) {
    return mapNavigationError(0, nameMatch[1], url);
  }
  return {
    kind: "other",
    url,
    error_code: "ERR_FAILED",
    message: message || "navigation failed",
    can_proceed_unsafe: false,
    auto_retry_eligible: false,
    occurred_at: now(),
  };
}

function easeInOutCubic(t: number): number {
  return t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2;
}

export function pointerTrajectory(
  fromX: number,
  fromY: number,
  toX: number,
  toY: number,
  steps = 10,
): Array<{ x: number; y: number }> {
  const count = Math.max(1, Math.round(steps));
  const points: Array<{ x: number; y: number }> = [];
  for (let index = 1; index <= count; index += 1) {
    const eased = easeInOutCubic(index / count);
    points.push({
      x: Math.round((fromX + (toX - fromX) * eased) * 100) / 100,
      y: Math.round((fromY + (toY - fromY) * eased) * 100) / 100,
    });
  }
  return points;
}

export function scrollSteps(delta: number, steps = 8): number[] {
  const count = Math.max(1, Math.round(steps));
  const parts: number[] = [];
  let emitted = 0;
  for (let index = 1; index <= count; index += 1) {
    const target = delta * easeInOutCubic(index / count);
    const part = target - emitted;
    emitted = target;
    parts.push(part);
  }
  return parts;
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export const SUPPORTED_ACTION_KINDS = [
  "click",
  "dblclick",
  "hover",
  "type",
  "press",
  "key",
  "scroll",
  "navigate",
  "back",
  "forward",
  "reload",
  "wait",
  "script_evaluate",
] as const;

export const NAVIGATION_ERROR_TITLE_PREFIX = "Navigation failed:";

const AGENT_OVERLAY_SCRIPT = `(() => {
  const KEY = '__braidAgentOverlay';
  try {
    if (window[KEY] && document.getElementById('braid-agent-overlay')) return true;
    const previous = document.getElementById('braid-agent-overlay');
    if (previous) previous.remove();
    const host = document.createElement('div');
    host.id = 'braid-agent-overlay';
    host.style.cssText = 'position:fixed;left:0;top:0;width:0;height:0;pointer-events:none;z-index:2147483647;';
    const shadow = host.attachShadow({ mode: 'open' });
    shadow.innerHTML = [
      '<style>',
      '.cursor{position:fixed;left:0;top:0;width:16px;height:16px;margin:-8px 0 0 -8px;border-radius:50%;background:rgba(239,68,68,.9);border:2px solid #fff;box-shadow:0 1px 4px rgba(0,0,0,.35);opacity:0;transition:opacity .12s ease}',
      '.cursor.on{opacity:1}',
      '.ripple{position:fixed;width:38px;height:38px;margin:-19px 0 0 -19px;border-radius:50%;border:3px solid rgba(239,68,68,.9);box-sizing:border-box;animation:braid-ripple .5s ease-out forwards}',
      '@keyframes braid-ripple{from{transform:scale(.25);opacity:.95}to{transform:scale(1.7);opacity:0}}',
      '.badge{position:fixed;padding:4px 10px;border-radius:999px;background:rgba(17,24,39,.9);color:#fff;font:600 12px/1.2 -apple-system,BlinkMacSystemFont,sans-serif;box-shadow:0 2px 8px rgba(0,0,0,.3);opacity:0;transition:opacity .12s ease;transform:translate(14px,14px);white-space:nowrap}',
      '.badge.on{opacity:1}',
      '.scroll{position:fixed;width:26px;height:26px;margin:-13px 0 0 -13px;border-radius:50%;background:rgba(17,24,39,.78);color:#fff;display:flex;align-items:center;justify-content:center;font:700 14px sans-serif;opacity:0;transition:opacity .15s ease}',
      '.scroll.on{opacity:1}',
      '</style>',
      '<div class="cursor"></div><div class="badge"></div><div class="scroll">↓</div>'
    ].join('');
    const cursor = shadow.querySelector('.cursor');
    const badge = shadow.querySelector('.badge');
    const scrollBadge = shadow.querySelector('.scroll');
    let x = window.innerWidth / 2;
    let y = window.innerHeight / 2;
    let hideTimer = 0;
    const show = () => {
      cursor.classList.add('on');
      window.clearTimeout(hideTimer);
      hideTimer = window.setTimeout(() => { cursor.classList.remove('on'); badge.classList.remove('on'); }, 8000);
    };
    const api = {
      moveTo(nx, ny, duration) {
        show();
        const sx = x;
        const sy = y;
        const started = performance.now();
        const ms = Math.max(1, Number(duration) || 120);
        const step = (clock) => {
          const t = Math.min(1, (clock - started) / ms);
          const e = t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
          x = sx + (nx - sx) * e;
          y = sy + (ny - sy) * e;
          cursor.style.transform = 'translate(' + x + 'px,' + y + 'px)';
          if (t < 1) requestAnimationFrame(step);
        };
        requestAnimationFrame(step);
      },
      click(px, py) {
        x = px;
        y = py;
        cursor.style.transform = 'translate(' + px + 'px,' + py + 'px)';
        show();
        const ripple = document.createElement('div');
        ripple.className = 'ripple';
        ripple.style.left = px + 'px';
        ripple.style.top = py + 'px';
        shadow.appendChild(ripple);
        window.setTimeout(() => ripple.remove(), 520);
      },
      typing(label) {
        show();
        if (label) {
          badge.textContent = label;
          badge.style.left = x + 'px';
          badge.style.top = y + 'px';
          badge.classList.add('on');
        } else {
          badge.classList.remove('on');
        }
      },
      scroll(dx, dy) {
        show();
        scrollBadge.style.left = x + 'px';
        scrollBadge.style.top = y + 'px';
        scrollBadge.textContent = (Number(dy) || Number(dx) || 0) >= 0 ? '↓' : '↑';
        scrollBadge.classList.add('on');
        window.clearTimeout(scrollBadge.__hideTimer);
        scrollBadge.__hideTimer = window.setTimeout(() => scrollBadge.classList.remove('on'), 600);
      },
      hide() {
        cursor.classList.remove('on');
        badge.classList.remove('on');
        scrollBadge.classList.remove('on');
      },
    };
    Object.defineProperty(window, KEY, { value: api, configurable: true });
    const attach = () => {
      if (!document.getElementById('braid-agent-overlay')) {
        (document.documentElement || document.body).appendChild(host);
      }
    };
    attach();
    return true;
  } catch (error) {
    return false;
  }
})()`;

const SNAPSHOT_SCRIPT = `(() => {
  const selector = 'a[href],button,input,select,textarea,[role="button"],[role="link"],[role="textbox"],[role="combobox"],[role="searchbox"],[contenteditable="true"],summary';
  const elements = Array.from(document.querySelectorAll(selector)).slice(0, 200);
  const nodes = elements.map((el, index) => {
    const rect = el.getBoundingClientRect();
    const tag = el.tagName.toLowerCase();
    const inputType = tag === 'input' ? String(el.getAttribute('type') || 'text').toLowerCase() : '';
    let role = el.getAttribute('role');
    if (!role) {
      if (tag === 'a') role = 'link';
      else if (tag === 'button') role = 'button';
      else if (tag === 'input') role = inputType === 'search' ? 'searchbox' : ['button', 'submit', 'reset', 'image'].includes(inputType) ? 'button' : inputType === 'checkbox' ? 'checkbox' : inputType === 'radio' ? 'radio' : 'textbox';
      else if (tag === 'textarea') role = 'textbox';
      else if (tag === 'select') role = 'combobox';
      else role = tag;
    }
    const imgAlt = tag === 'a' ? (el.querySelector('img[alt]')?.getAttribute('alt') || '') : '';
    const label = el.getAttribute('aria-label') || el.getAttribute('placeholder') || (el.innerText || '').trim() || el.getAttribute('title') || (el.value && inputType !== 'password' ? el.value : '') || imgAlt || (el.getAttribute('href') || '');
    let value = null;
    if (tag === 'input' || tag === 'textarea' || tag === 'select') {
      const raw = el.value == null ? '' : String(el.value);
      value = inputType === 'password' ? (raw ? '••••' : '') : raw;
    }
    const href = el.getAttribute('href');
    return {
      ref: 'e' + (index + 1),
      tag,
      role,
      name: String(label).trim().replace(/\\s+/g, ' ').slice(0, 240),
      value,
      url: href && href !== '#' ? href : null,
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
    ready_state: document.readyState,
    text: (document.body?.innerText || '').slice(0, 12000),
    nodes,
  };
})()`;

const ACTIVE_ELEMENT_EDITABLE_SCRIPT = `(() => {
  const el = document.activeElement;
  if (!el) return { editable: false, tag: 'none', role: 'none', value: '' };
  const tag = el.tagName.toLowerCase();
  const inputType = tag === 'input' ? String(el.getAttribute('type') || 'text').toLowerCase() : '';
  const nonTextInput = ['button', 'submit', 'reset', 'checkbox', 'radio', 'file', 'image', 'range', 'color', 'hidden'].includes(inputType);
  const editable = (tag === 'input' && !nonTextInput && !el.disabled && !el.readOnly) || (tag === 'textarea' && !el.disabled && !el.readOnly) || el.isContentEditable === true;
  return {
    editable: editable === true,
    tag,
    role: el.getAttribute('role') || tag,
    value: tag === 'input' && inputType === 'password' ? (el.value ? '••••' : '') : (el.value == null ? '' : String(el.value)),
  };
})()`;

function isErrorPageUrl(url: string): boolean {
  return (
    url.startsWith("chrome-error://") ||
    url.startsWith("data:text/html,chrome-error")
  );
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
  private networkBySession = new Map<string, BrowserNetworkEntryPayload[]>();
  private consoleBySession = new Map<string, BrowserConsoleEntryPayload[]>();
  private pendingNetworkBySession = new Map<
    string,
    Map<string, PendingNetworkRequest>
  >();
  private viewportPrefsBySession = new Map<
    string,
    { width: number; height: number; fitWidth: boolean }
  >();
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
    if (this.bridgeEvents.length > 4000) {
      this.bridgeEvents.splice(0, this.bridgeEvents.length - 4000);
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
      last_error: null,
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

  private async attachPage(
    session: BrowserSessionRecord,
    guest: WebContents,
    requestedUrl: string,
  ): Promise<void> {
    const previous = this.pages.get(session.session_id);
    if (previous && previous.guest.id !== guest.id) {
      this.pageSessionByWebContentsId.delete(previous.guest.id);
    }
    const prefs = this.viewportPrefsBySession.get(session.session_id);
    const page: PageRecord = {
      sessionId: session.session_id,
      guest,
      refs: new Map(),
      lastSnapshotId: null,
      generation: 0,
      zoomPercent: 100,
      listenersInstalled: true,
      lastError: null,
      cursor: null,
      debuggerBound: false,
      loadWaiters: [],
      manualZoom: false,
      fitWidth: prefs?.fitWidth ?? false,
      emulatedViewport: false,
      autoFitScale: 1,
      autoFitTimer: null,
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
    guest.on("did-finish-load", () => {
      if (current() !== page) return;
      page.lastError = null;
      this.refreshGuestMeta(page);
      this.updateSession(session, {
        loading: false,
        status: "active",
        last_error: null,
      });
      this.resolveLoadWaiters(page);
      this.scheduleAutoFit(page, 120);
    });
    guest.on(
      "did-fail-load",
      (
        _event: ElectronEvent,
        errorCode: number,
        errorDescription: string,
        validatedURL: string,
        isMainFrame: boolean,
      ) => {
        if (current() !== page) return;
        if (isMainFrame === false) return;
        if (errorCode === -3) return;
        const targetUrl =
          validatedURL || session.url || guest.getURL() || "about:blank";
        const error = mapNavigationError(
          errorCode,
          errorDescription,
          targetUrl,
        );
        page.lastError = error;
        page.generation += 1;
        this.updateSession(session, {
          loading: false,
          status: "active",
          url: targetUrl,
          title: `${NAVIGATION_ERROR_TITLE_PREFIX} ${error.error_code}`,
          last_error: error,
        });
        this.resolveLoadWaiters(page);
      },
    );
    guest.on("did-stop-loading", () => {
      if (current() !== page) return;
      if (!page.lastError) {
        this.refreshGuestMeta(page);
      }
      this.updateSession(session, {
        loading: false,
        status: page.lastError ? session.status : "active",
        last_error: page.lastError,
      });
      this.resolveLoadWaiters(page);
      if (!page.lastError) {
        this.scheduleAutoFit(page, 120);
      }
    });
    const onNavigate = (): void => {
      if (current() !== page) return;
      if (!page.lastError) {
        this.refreshGuestMeta(page);
      }
      this.updateSession(session, {
        loading: guest.isLoading(),
        status: guest.isLoading() ? "active" : session.status,
      });
    };
    guest.on("did-navigate", onNavigate);
    guest.on("did-navigate-in-page", onNavigate);
    guest.on("page-title-updated", (_event, title) => {
      if (current() !== page) return;
      if (page.lastError || isErrorPageUrl(guest.getURL())) return;
      this.updateSession(session, { title: title || session.title });
    });
    guest.on("page-favicon-updated", (_event, favicons) => {
      if (current() !== page) return;
      if (page.lastError) return;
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
      this.resolveLoadWaiters(page);
      void details;
    });
    guest.once("destroyed", () => {
      if (page.autoFitTimer !== null) {
        clearTimeout(page.autoFitTimer);
        page.autoFitTimer = null;
      }
      if (this.pages.get(session.session_id) === page) {
        this.pages.delete(session.session_id);
        this.pageSessionByWebContentsId.delete(guest.id);
        this.resolveLoadWaiters(page);
        this.updateSession(session, { loading: false, status: "idle" });
      }
    });

    const targetUrl = isAllowedNavigationUrl(session.url)
      ? session.url
      : isAllowedNavigationUrl(requestedUrl)
        ? requestedUrl
        : "about:blank";
    if (targetUrl !== "about:blank") {
      page.lastError = null;
      await this.debuggerFor(page).catch(() => undefined);
      void guest.loadURL(targetUrl).catch((error: unknown) => {
        if (current() !== page) return;
        if (!page.lastError) {
          page.lastError = parseLoadUrlError(error, targetUrl);
        }
        this.updateSession(session, {
          loading: false,
          status: "active",
          url: targetUrl,
          title: `${NAVIGATION_ERROR_TITLE_PREFIX} ${page.lastError.error_code}`,
          last_error: page.lastError,
        });
        this.resolveLoadWaiters(page);
      });
    }
    if (page.zoomPercent !== 100) {
      guest.setZoomFactor(page.zoomPercent / 100);
    }
  }

  private resolveLoadWaiters(page: PageRecord): void {
    const waiters = page.loadWaiters.splice(0, page.loadWaiters.length);
    for (const resolve of waiters) {
      try {
        resolve();
      } catch {
        // A waiter must never block the remaining waiters.
      }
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
    if (!url || isErrorPageUrl(url)) {
      // Chromium error pages report a synthetic URL/title; never let them
      // overwrite the attempted navigation target or error description.
      return;
    }
    const title = guest.getTitle();
    const patch: Partial<BrowserSessionRecord> = {};
    if (isAllowedNavigationUrl(url) && url !== session.url) {
      patch.url = url;
    }
    if (title && title !== session.title && !page.lastError) {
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
    if (!page.debuggerBound) {
      page.debuggerBound = true;
      const withEvents = dbg as Debugger & {
        on?: (
          event: string,
          listener: (
            event: ElectronEvent,
            method: string,
            params: unknown,
          ) => void,
        ) => void;
      };
      if (typeof withEvents.on === "function") {
        withEvents.on("message", (_event, method, params) => {
          this.onDebuggerMessage(page.sessionId, method, params);
        });
      }
      for (const domain of ["Network.enable", "Runtime.enable", "Log.enable"]) {
        try {
          await dbg.sendCommand(domain, {});
        } catch {
          // Domain capture is best-effort; some pages may reject a domain.
        }
      }
    }
    return dbg;
  }

  private onDebuggerMessage(
    sessionId: string,
    method: string,
    rawParams: unknown,
  ): void {
    const params =
      rawParams && typeof rawParams === "object"
        ? (rawParams as Record<string, unknown>)
        : {};
    if (method === "Network.requestWillBeSent") {
      const requestId = String(params.requestId ?? "");
      const request =
        params.request && typeof params.request === "object"
          ? (params.request as Record<string, unknown>)
          : {};
      if (!requestId) return;
      let pending = this.pendingNetworkBySession.get(sessionId);
      if (!pending) {
        pending = new Map();
        this.pendingNetworkBySession.set(sessionId, pending);
      }
      pending.set(requestId, {
        request_id: requestId,
        url: String(request.url ?? ""),
        method: String(request.method ?? "GET"),
        resource_type: String(params.type ?? "Other"),
        started_at: now(),
      });
      return;
    }
    if (method === "Network.responseReceived") {
      const requestId = String(params.requestId ?? "");
      if (!requestId) return;
      const pending = this.pendingNetworkBySession
        .get(sessionId)
        ?.get(requestId);
      const response =
        params.response && typeof params.response === "object"
          ? (params.response as Record<string, unknown>)
          : {};
      const status = Number(response.status);
      const entry: BrowserNetworkEntryPayload = {
        request_id: requestId,
        session_id: sessionId,
        url: String(response.url ?? pending?.url ?? ""),
        method: pending?.method ?? "GET",
        resource_type: String(params.type ?? pending?.resource_type ?? "Other"),
        status: Number.isFinite(status) ? status : null,
        status_text:
          typeof response.statusText === "string" ? response.statusText : null,
        mime_type:
          typeof response.mimeType === "string" ? response.mimeType : null,
        started_at: pending?.started_at ?? now(),
        duration_ms: pending ? Math.max(0, now() - pending.started_at) : null,
        failed: false,
        failure_reason: null,
        redacted_headers: {},
      };
      this.pendingNetworkBySession.get(sessionId)?.delete(requestId);
      this.pushNetworkEntry(entry);
      return;
    }
    if (method === "Network.loadingFailed") {
      const requestId = String(params.requestId ?? "");
      if (!requestId) return;
      const pending = this.pendingNetworkBySession
        .get(sessionId)
        ?.get(requestId);
      this.pendingNetworkBySession.get(sessionId)?.delete(requestId);
      const errorText =
        typeof params.errorText === "string" ? params.errorText : "failed";
      const cancelled = params.canceled === true;
      const entry: BrowserNetworkEntryPayload = {
        request_id: requestId,
        session_id: sessionId,
        url: pending?.url ?? "",
        method: pending?.method ?? "GET",
        resource_type: String(params.type ?? pending?.resource_type ?? "Other"),
        status: null,
        status_text: null,
        mime_type: null,
        started_at: pending?.started_at ?? now(),
        duration_ms: pending ? Math.max(0, now() - pending.started_at) : null,
        failed: true,
        failure_reason: cancelled ? `${errorText} (cancelled)` : errorText,
        redacted_headers: {},
      };
      this.pushNetworkEntry(entry);
      return;
    }
    if (method === "Runtime.consoleAPICalled") {
      const rawLevel = String(params.type ?? "log").toLowerCase();
      const level: BrowserConsoleEntryPayload["level"] =
        rawLevel === "error" || rawLevel === "assert"
          ? "error"
          : rawLevel === "warning" || rawLevel === "warn"
            ? "warning"
            : rawLevel === "debug" || rawLevel === "trace"
              ? "debug"
              : "info";
      const args = Array.isArray(params.args) ? params.args : [];
      const text = args
        .map((arg) => {
          if (!arg || typeof arg !== "object") return String(arg ?? "");
          const item = arg as Record<string, unknown>;
          if (item.value !== undefined && item.value !== null) {
            return typeof item.value === "string"
              ? item.value
              : JSON.stringify(item.value);
          }
          if (typeof item.description === "string") return item.description;
          if (typeof item.type === "string") return item.type;
          return "";
        })
        .join(" ")
        .slice(0, 2000);
      this.pushConsoleEntry({
        entry_id: randomUUID(),
        session_id: sessionId,
        level,
        text,
        url: null,
        line: null,
        column: null,
        timestamp: now(),
      });
      return;
    }
    if (method === "Log.entryAdded") {
      const entry =
        params.entry && typeof params.entry === "object"
          ? (params.entry as Record<string, unknown>)
          : null;
      if (!entry) return;
      const rawLevel = String(entry.level ?? "info").toLowerCase();
      const level: BrowserConsoleEntryPayload["level"] =
        rawLevel === "error"
          ? "error"
          : rawLevel === "warning" || rawLevel === "warn"
            ? "warning"
            : rawLevel === "verbose" || rawLevel === "debug"
              ? "debug"
              : "info";
      this.pushConsoleEntry({
        entry_id: randomUUID(),
        session_id: sessionId,
        level,
        text: String(entry.text ?? "").slice(0, 2000),
        url: typeof entry.url === "string" ? entry.url : null,
        line: typeof entry.lineNumber === "number" ? entry.lineNumber : null,
        column:
          typeof entry.columnNumber === "number" ? entry.columnNumber : null,
        timestamp: now(),
      });
    }
  }

  private pushNetworkEntry(entry: BrowserNetworkEntryPayload): void {
    const list = this.networkBySession.get(entry.session_id) ?? [];
    list.push(entry);
    if (list.length > 200) {
      list.splice(0, list.length - 200);
    }
    this.networkBySession.set(entry.session_id, list);
    this.emit({ type: "network_entry", entry: clone(entry) });
  }

  private pushConsoleEntry(entry: BrowserConsoleEntryPayload): void {
    const list = this.consoleBySession.get(entry.session_id) ?? [];
    list.push(entry);
    if (list.length > 200) {
      list.splice(0, list.length - 200);
    }
    this.consoleBySession.set(entry.session_id, list);
    this.emit({ type: "console_entry", entry: clone(entry) });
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

  private requestRemount(sessionId: string): void {
    const session = this.sessions.find(
      (candidate) => candidate.session_id === sessionId,
    );
    this.emit({
      type: "session_remount_requested",
      session_id: sessionId,
      space_id: session?.space_id ?? null,
    });
  }

  /** Wait briefly for the renderer to mount and register the session's webview guest. */
  private async waitForPage(
    sessionId: string,
    timeoutMs = 8_000,
  ): Promise<PageRecord | undefined> {
    const deadline = Date.now() + timeoutMs;
    const startedAt = Date.now();
    let requestedRemount = false;
    for (;;) {
      const page = this.pageFor(sessionId);
      if (page && !page.guest.isDestroyed()) {
        return page;
      }
      if (page?.guest.isDestroyed()) {
        this.pages.delete(sessionId);
        this.pageSessionByWebContentsId.delete(page.guest.id);
      }
      if (!requestedRemount && Date.now() - startedAt >= 150) {
        requestedRemount = true;
        this.requestRemount(sessionId);
      }
      if (Date.now() >= deadline) {
        return this.pageFor(sessionId);
      }
      await delay(40);
    }
  }

  private pageMounted(page: PageRecord | undefined): page is PageRecord {
    return Boolean(page && !page.guest.isDestroyed());
  }

  private pageError(page: PageRecord): BrowserNavigationErrorPayload | null {
    return page.lastError;
  }

  private unmountedPageError(sessionId: string): Error {
    const session = this.sessions.find(
      (candidate) => candidate.session_id === sessionId,
    );
    const state = session?.status === "crashed" ? "crashed" : "not mounted yet";
    return new Error(
      `browser page is ${state}: open or focus the Browser tab for session \`${sessionId}\` so the renderer mounts its webview, then retry`,
    );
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
    knownPage?: PageRecord,
  ): Promise<{ x: number; y: number }> {
    const x =
      typeof payload.x === "number" && Number.isFinite(payload.x)
        ? payload.x
        : null;
    const y =
      typeof payload.y === "number" && Number.isFinite(payload.y)
        ? payload.y
        : null;
    if (x !== null && y !== null) {
      return { x, y };
    }
    const ref = typeof payload.ref === "string" ? payload.ref : "";
    const page = knownPage ?? this.pageFor(sessionId);
    if (this.pageMounted(page) && ref) {
      let point = page.refs.get(ref);
      if (!point) {
        // The snapshot may have come from a remounted guest or the renderer may
        // have re-rendered; refresh element refs once before failing.
        try {
          const data = await this.captureSnapshotData(page);
          this.applyRefs(page, data);
          point = page.refs.get(ref);
        } catch {
          point = undefined;
        }
      }
      if (point) {
        return { x: point.x, y: point.y };
      }
      throw new Error(
        `browser action target is missing or stale (ref \`${ref}\`): call browser_snapshot for fresh refs and retry`,
      );
    }
    throw new Error(
      ref
        ? `browser action target is missing or stale (ref \`${ref}\`): the page is not ready; call browser_snapshot and retry`
        : "browser action target requires finite x/y coordinates or a ref",
    );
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
      last_error: null,
    });
    const page = await this.waitForPage(sessionId);
    if (this.pageMounted(page)) {
      page.lastError = null;
      page.generation += 1;
      await this.debuggerFor(page).catch(() => undefined);
      const timeoutMs = 15_000;
      const completion = new Promise<void>((resolve) => {
        let finished = false;
        const finish = (): void => {
          if (finished) return;
          finished = true;
          clearTimeout(timer);
          resolve();
        };
        const timer = setTimeout(finish, timeoutMs);
        page.loadWaiters.push(finish);
      });
      await page.guest.loadURL(url).catch((error: unknown) => {
        if (!page.lastError) {
          page.lastError = parseLoadUrlError(error, url);
        }
        const failure = page.lastError;
        this.updateSession(session, {
          loading: false,
          status: "active",
          url,
          title: `${NAVIGATION_ERROR_TITLE_PREFIX} ${failure.error_code}`,
          last_error: failure,
        });
        this.resolveLoadWaiters(page);
      });
      await completion;
      this.refreshGuestMeta(page);
      await this.applyAutoFit(page).catch(() => undefined);
      const error = this.pageError(page);
      const guestUrl = page.guest.getURL();
      const finalUrl = error
        ? error.url || url
        : !guestUrl || isErrorPageUrl(guestUrl)
          ? url
          : guestUrl;
      this.updateSession(session, {
        loading: false,
        status: "active",
        url: finalUrl,
        title: error
          ? `${NAVIGATION_ERROR_TITLE_PREFIX} ${error.error_code}`
          : session.title,
        last_error: error,
      });
      return {
        session: clone(session),
        snapshot: null,
        navigation_error: error,
      };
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

  private async waitForDocumentReady(
    page: PageRecord,
    timeoutMs = 2_500,
  ): Promise<string> {
    const started = Date.now();
    let state = "complete";
    for (;;) {
      try {
        state = await this.evaluate<string>(page, "document.readyState");
      } catch {
        return "complete";
      }
      if (state === "complete" || Date.now() - started >= timeoutMs) {
        return state;
      }
      await delay(60);
    }
  }

  private async captureSnapshotData(page: PageRecord): Promise<{
    url: string;
    title: string;
    ready_state?: string;
    text: string;
    nodes: Array<{
      ref: string;
      tag: string;
      role: string;
      name: string;
      value: string | null;
      url: string | null;
      x: number;
      y: number;
      width: number;
      height: number;
      visible: boolean;
      interactive: boolean;
      disabled: boolean;
    }>;
  }> {
    return this.evaluate(page, SNAPSHOT_SCRIPT);
  }

  private applyRefs(
    page: PageRecord,
    data: {
      nodes: Array<{
        ref: string;
        x: number;
        y: number;
        width: number;
        height: number;
      }>;
    },
  ): void {
    page.refs.clear();
    for (const node of data.nodes) {
      page.refs.set(node.ref, {
        x: node.x,
        y: node.y,
        width: node.width,
        height: node.height,
      });
    }
  }

  private errorSnapshot(
    session: BrowserSessionRecord,
    page: PageRecord,
    error: BrowserNavigationErrorPayload,
  ): Record<string, unknown> {
    page.lastError = error;
    page.generation += 1;
    const snapshotId = randomUUID();
    page.lastSnapshotId = snapshotId;
    const title = `${NAVIGATION_ERROR_TITLE_PREFIX} ${error.error_code}`;
    const text = `${title} (${error.kind}) — ${error.message} — ${error.url}`;
    this.updateSession(session, {
      last_snapshot_id: snapshotId,
      url: error.url || session.url,
      title,
      loading: false,
      last_error: error,
    });
    return {
      snapshot: {
        snapshot_id: snapshotId,
        session_id: session.session_id,
        generation: page.generation,
        url: error.url || session.url,
        title,
        format: "ax_tree",
        nodes: [],
        node_count: 0,
        text_excerpt: text,
        text_truncated: false,
        screenshot_blob_sha256: null,
        captured_at: now(),
        diff: null,
      },
    };
  }

  private async snapshot(sessionId: string): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!this.pageMounted(page)) {
      throw this.unmountedPageError(sessionId);
    }
    if (page.lastError) {
      return this.errorSnapshot(session, page, page.lastError);
    }
    const guestUrl = page.guest.getURL();
    if (isErrorPageUrl(guestUrl)) {
      const error = mapNavigationError(
        0,
        "ERR_FAILED",
        session.url || guestUrl,
      );
      return this.errorSnapshot(session, page, error);
    }
    await this.waitForDocumentReady(page);
    const data = await this.captureSnapshotData(page);
    if (isErrorPageUrl(data.url)) {
      const error =
        page.lastError ?? mapNavigationError(0, "ERR_FAILED", session.url);
      return this.errorSnapshot(session, page, error);
    }
    this.applyRefs(page, data);
    const nodes = data.nodes.map((node) => ({
      ref: node.ref,
      frame_id: "main",
      backend_node_id: null,
      role: node.role,
      name: node.name,
      value: node.value ?? null,
      url: node.url,
      x: node.x,
      y: node.y,
      width: node.width,
      height: node.height,
      visible: node.visible,
      interactive: node.interactive,
      disabled: node.disabled,
    }));
    const snapshotId = randomUUID();
    page.lastSnapshotId = snapshotId;
    page.generation += 1;
    this.updateSession(session, {
      last_snapshot_id: snapshotId,
      url: data.url || session.url,
      title: data.title || session.title,
      last_error: null,
    });
    const snapshot = {
      snapshot_id: snapshotId,
      session_id: session.session_id,
      generation: page.generation,
      url: data.url,
      title: data.title,
      format: "ax_tree",
      nodes,
      node_count: nodes.length,
      text_excerpt: data.text,
      text_truncated: data.text.length >= 12000,
      screenshot_blob_sha256: null,
      captured_at: now(),
      diff: null,
    };
    return { snapshot };
  }

  private async ensureAgentOverlay(page: PageRecord): Promise<void> {
    try {
      await this.evaluate(page, AGENT_OVERLAY_SCRIPT);
    } catch {
      // Visual feedback is best-effort and must never fail the action.
    }
  }

  private async callOverlay(page: PageRecord, body: string): Promise<void> {
    try {
      await this.evaluate(
        page,
        `(() => { const api = window.__braidAgentOverlay; if (!api) return false; ${body}; return true; })()`,
      );
    } catch {
      // Best-effort overlay call.
    }
  }

  private async viewportSize(page: PageRecord): Promise<{
    width: number;
    height: number;
  }> {
    try {
      const size = await this.evaluate<{ width: number; height: number }>(
        page,
        "({ width: window.innerWidth, height: window.innerHeight })",
      );
      if (
        size &&
        Number.isFinite(size.width) &&
        Number.isFinite(size.height) &&
        size.width > 0 &&
        size.height > 0
      ) {
        return size;
      }
    } catch {
      // fall through to the default viewport
    }
    return { width: 1280, height: 800 };
  }

  private async movePointer(
    page: PageRecord,
    dbg: Debugger,
    target: { x: number; y: number },
  ): Promise<void> {
    const viewport = await this.viewportSize(page);
    const start = page.cursor ?? {
      x: Math.max(0, Math.min(viewport.width, target.x - 56)),
      y: Math.max(0, Math.min(viewport.height, target.y - 40)),
    };
    const trajectory = pointerTrajectory(
      start.x,
      start.y,
      target.x,
      target.y,
      10,
    );
    const durationMs = 140;
    await this.ensureAgentOverlay(page);
    await this.callOverlay(
      page,
      `api.moveTo(${target.x}, ${target.y}, ${durationMs})`,
    );
    for (const point of trajectory) {
      await dbg.sendCommand("Input.dispatchMouseEvent", {
        type: "mouseMoved",
        x: point.x,
        y: point.y,
      });
      await delay(14);
    }
    page.cursor = { x: target.x, y: target.y };
  }

  private async waitForActionSettle(
    page: PageRecord,
    waitMs?: number,
  ): Promise<void> {
    const timeout = Math.min(
      15_000,
      Math.max(300, Number.isFinite(waitMs) ? Number(waitMs) : 8_000),
    );
    const started = Date.now();
    const initialUrl = page.guest.getURL();
    let navigationStarted = page.guest.isLoading();
    while (Date.now() - started < timeout) {
      const loading = page.guest.isLoading();
      if (loading) {
        navigationStarted = true;
      }
      const url = page.guest.getURL();
      if (navigationStarted || url !== initialUrl) {
        if (!loading) {
          await this.waitForDocumentReady(
            page,
            Math.min(1_500, Math.max(0, timeout - (Date.now() - started))),
          );
          break;
        }
      } else if (Date.now() - started >= 350) {
        await delay(30);
        if (!page.guest.isLoading() && page.guest.getURL() === initialUrl) {
          break;
        }
      }
      await delay(35);
    }
    await delay(25);
  }

  private async scrollPosition(
    page: PageRecord,
  ): Promise<{ x: number; y: number }> {
    try {
      const value = await this.evaluate<{ x: number; y: number }>(
        page,
        "({ x: Math.round(window.scrollX), y: Math.round(window.scrollY) })",
      );
      if (value && Number.isFinite(value.x) && Number.isFinite(value.y)) {
        return value;
      }
    } catch {
      // Ignore pages that restrict script evaluation.
    }
    return { x: 0, y: 0 };
  }

  private normalizeKeyName(raw: string): string {
    const trimmed = raw.trim();
    const aliases: Record<string, string> = {
      return: "Enter",
      esc: "Escape",
      escape: "Escape",
      space: " ",
      spacebar: " ",
      enter: "Enter",
      tab: "Tab",
      backspace: "Backspace",
      delete: "Delete",
      del: "Delete",
      arrowup: "ArrowUp",
      arrowdown: "ArrowDown",
      arrowleft: "ArrowLeft",
      arrowright: "ArrowRight",
      home: "Home",
      end: "End",
      pageup: "PageUp",
      pagedown: "PageDown",
    };
    return aliases[trimmed.toLowerCase()] ?? raw;
  }

  private async act(
    sessionId: string,
    request: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!this.pageMounted(page)) {
      throw this.unmountedPageError(sessionId);
    }
    const rawKind = String(request.kind ?? "");
    const kind = rawKind === "key" ? "press" : rawKind;
    if (!(SUPPORTED_ACTION_KINDS as readonly string[]).includes(kind)) {
      throw new Error(
        `browser action \`${rawKind}\` is not supported yet; supported kinds: ${SUPPORTED_ACTION_KINDS.join(", ")}`,
      );
    }
    if (kind === "navigate") {
      return this.navigate(sessionId, { url: request.url ?? "" });
    }
    const started = now();
    let facts: string[] = [];
    try {
      switch (kind) {
        case "back":
        case "forward": {
          const history = page.guest.navigationHistory;
          if (kind === "back" && history.canGoBack()) {
            history.goBack();
          } else if (kind === "forward" && history.canGoForward()) {
            history.goForward();
          }
          await this.waitForActionSettle(
            page,
            request.wait_ms as number | undefined,
          );
          facts = [`history ${kind}`];
          break;
        }
        case "reload": {
          page.guest.reload();
          await this.waitForActionSettle(
            page,
            request.wait_ms as number | undefined,
          );
          facts = ["reloaded page"];
          break;
        }
        case "click":
        case "dblclick": {
          const point = await this.resolvePoint(sessionId, request, page);
          const button = String(request.button ?? "left");
          const count = kind === "dblclick" ? 2 : 1;
          const dbg = await this.debuggerFor(page);
          await this.movePointer(page, dbg, point);
          await this.callOverlay(page, `api.click(${point.x}, ${point.y})`);
          await delay(25);
          for (let clickCount = 1; clickCount <= count; clickCount += 1) {
            await dbg.sendCommand("Input.dispatchMouseEvent", {
              type: "mousePressed",
              x: point.x,
              y: point.y,
              button,
              buttons: 1,
              clickCount,
            });
            await delay(30);
            await dbg.sendCommand("Input.dispatchMouseEvent", {
              type: "mouseReleased",
              x: point.x,
              y: point.y,
              button,
              buttons: 0,
              clickCount,
            });
            if (clickCount < count) {
              await delay(70);
              await this.callOverlay(page, `api.click(${point.x}, ${point.y})`);
            }
          }
          await this.waitForActionSettle(
            page,
            request.wait_ms as number | undefined,
          );
          facts = [`clicked at ${point.x},${point.y}`];
          break;
        }
        case "hover": {
          const point = await this.resolvePoint(sessionId, request, page);
          const dbg = await this.debuggerFor(page);
          await this.movePointer(page, dbg, point);
          facts = [`hovered at ${point.x},${point.y}`];
          break;
        }
        case "scroll": {
          let point: { x: number; y: number };
          try {
            point = await this.resolvePoint(sessionId, request, page);
          } catch {
            const viewport = await this.viewportSize(page);
            point = {
              x: Math.round(viewport.width / 2),
              y: Math.round(viewport.height / 2),
            };
          }
          const deltaX = Number(request.delta_x ?? 0);
          const deltaY = Number(request.delta_y ?? 0);
          const finiteDeltaX = Number.isFinite(deltaX) ? deltaX : 0;
          const finiteDeltaY = Number.isFinite(deltaY) ? deltaY : 0;
          const dbg = await this.debuggerFor(page);
          const before = await this.scrollPosition(page);
          await this.ensureAgentOverlay(page);
          await this.callOverlay(
            page,
            `api.moveTo(${point.x}, ${point.y}, 80)`,
          );
          await this.callOverlay(
            page,
            `api.scroll(${finiteDeltaX}, ${finiteDeltaY})`,
          );
          const xParts = scrollSteps(finiteDeltaX, 8);
          const yParts = scrollSteps(finiteDeltaY, 8);
          for (let index = 0; index < 8; index += 1) {
            await dbg.sendCommand("Input.dispatchMouseEvent", {
              type: "mouseWheel",
              x: point.x,
              y: point.y,
              deltaX: xParts[index],
              deltaY: yParts[index],
            });
            await delay(18);
          }
          await delay(80);
          const after = await this.scrollPosition(page);
          page.cursor = point;
          facts = [
            `scrolled page from (${before.x},${before.y}) to (${after.x},${after.y})`,
          ];
          break;
        }
        case "type": {
          const text = String(request.text ?? "");
          const target = await this.evaluate<{
            editable: boolean;
            tag: string;
            role: string;
            value: string;
          }>(page, ACTIVE_ELEMENT_EDITABLE_SCRIPT);
          if (!target?.editable) {
            throw new Error(
              "type target is not editable: click an input, textarea or contenteditable element first, then call type again",
            );
          }
          const dbg = await this.debuggerFor(page);
          await this.ensureAgentOverlay(page);
          await this.callOverlay(page, `api.typing("Typing…")`);
          const delayMs = Math.max(
            0,
            Math.min(80, Number(request.type_delay_ms ?? 15)),
          );
          for (const character of Array.from(text)) {
            await dbg.sendCommand("Input.insertText", { text: character });
            if (delayMs > 0) {
              await delay(delayMs);
            }
          }
          await this.callOverlay(page, `api.typing("")`);
          const after = await this.evaluate<{ value: string }>(
            page,
            ACTIVE_ELEMENT_EDITABLE_SCRIPT,
          );
          await this.waitForActionSettle(
            page,
            request.wait_ms as number | undefined,
          );
          facts = [
            `typed ${Array.from(text).length} characters into ${target.role}`,
            `field value: ${JSON.stringify(after?.value ?? "").slice(0, 200)}`,
          ];
          break;
        }
        case "press": {
          const key = this.normalizeKeyName(String(request.key ?? ""));
          if (!key) {
            throw new Error("press requires a key");
          }
          const dbg = await this.debuggerFor(page);
          await dbg.sendCommand(
            "Input.dispatchKeyEvent",
            keyPayload(key, request.modifiers, "keyDown"),
          );
          await delay(20);
          await dbg.sendCommand(
            "Input.dispatchKeyEvent",
            keyPayload(key, request.modifiers, "keyUp"),
          );
          await this.waitForActionSettle(
            page,
            request.wait_ms as number | undefined,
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
          throw new Error(
            `browser action \`${rawKind}\` is not supported yet; supported kinds: ${SUPPORTED_ACTION_KINDS.join(", ")}`,
          );
      }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      throw new Error(message);
    }
    if (
      ["click", "dblclick", "press", "back", "forward", "reload"].includes(
        kind,
      ) &&
      !page.lastError
    ) {
      await this.applyAutoFit(page).catch(() => undefined);
    }
    if (!page.lastError && !isErrorPageUrl(page.guest.getURL())) {
      this.refreshGuestMeta(page);
    }
    const guestUrl = page.guest.getURL();
    const error = page.lastError;
    const finalUrl = error
      ? error.url || session.url
      : !guestUrl || isErrorPageUrl(guestUrl)
        ? session.url
        : guestUrl;
    const loading = page.guest.isLoading();
    if (error) {
      facts = [
        ...facts,
        `navigation failed: ${error.error_code} (${error.kind})`,
      ];
    }
    if (finalUrl !== session.url || (error && session.last_error !== error)) {
      this.updateSession(session, {
        url: finalUrl,
        last_error: error,
        title: error
          ? `${NAVIGATION_ERROR_TITLE_PREFIX} ${error.error_code}`
          : session.title,
        loading,
        status: error ? "active" : session.status,
      });
    }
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
        settled: !loading,
      },
      session: clone(session),
      started_at: started,
    };
  }

  private async screenshot(
    sessionId: string,
    request: Record<string, unknown> = {},
  ): Promise<Record<string, unknown>> {
    const session = this.requireSession(sessionId);
    const page = await this.waitForPage(sessionId);
    if (!this.pageMounted(page)) {
      throw this.unmountedPageError(sessionId);
    }
    if (page.lastError || isErrorPageUrl(page.guest.getURL())) {
      const error =
        page.lastError ?? mapNavigationError(0, "ERR_FAILED", session.url);
      throw new Error(
        `screenshot unavailable: ${NAVIGATION_ERROR_TITLE_PREFIX} ${error.error_code} (${error.kind}) — ${error.message} — ${error.url}`,
      );
    }
    const ref =
      typeof request.ref === "string"
        ? request.ref
        : typeof request.node_ref === "string"
          ? request.node_ref
          : "";
    const fullPage = request.full_page === true;
    let bytes: Buffer | null = null;
    let width = 0;
    let height = 0;
    let captureFacts = ["captured page screenshot"];
    if (ref || fullPage) {
      const dbg = await this.debuggerFor(page).catch(() => undefined);
      if (dbg) {
        try {
          let clip: Record<string, unknown> | null = null;
          if (ref) {
            let rect = page.refs.get(ref);
            if (!rect) {
              const data = await this.captureSnapshotData(page);
              this.applyRefs(page, data);
              rect = page.refs.get(ref);
            }
            if (!rect) {
              throw new Error(
                `screenshot ref \`${ref}\` is missing or stale: call browser_snapshot for fresh refs and retry`,
              );
            }
            clip = {
              x: Math.max(0, rect.x - rect.width / 2 - 4),
              y: Math.max(0, rect.y - rect.height / 2 - 4),
              width: Math.max(1, rect.width + 8),
              height: Math.max(1, rect.height + 8),
              scale: 1,
            };
          } else {
            const metrics = (await dbg.sendCommand(
              "Page.getLayoutMetrics",
              {},
            )) as {
              cssContentSize?: { width: number; height: number };
              contentSize?: { width: number; height: number };
            };
            const size = metrics.cssContentSize ?? metrics.contentSize;
            if (size && size.width > 0 && size.height > 0) {
              clip = {
                x: 0,
                y: 0,
                width: Math.max(1, Math.ceil(size.width)),
                height: Math.max(1, Math.ceil(size.height)),
                scale: 1,
              };
            }
          }
          const result = (await dbg.sendCommand("Page.captureScreenshot", {
            format: "png",
            fromSurface: true,
            captureBeyondViewport: true,
            ...(clip ? { clip } : {}),
          })) as { data?: unknown };
          if (typeof result.data === "string" && result.data.length > 0) {
            const captured = Buffer.from(result.data, "base64");
            if (captured.length >= 24) {
              bytes = captured;
              width = captured.readUInt32BE(16);
              height = captured.readUInt32BE(20);
              captureFacts = [
                ref
                  ? `captured element screenshot for ref ${ref}`
                  : "captured full-page screenshot",
              ];
            }
          }
        } catch (error) {
          if (ref) {
            throw error;
          }
          // Full-page capture is best-effort; fall back to the viewport below.
        }
      }
    }
    if (!bytes) {
      const image = await page.guest.capturePage();
      const size = image.getSize();
      width = size.width;
      height = size.height;
      bytes = image.toPNG();
    }
    const sha = createHash("sha256").update(bytes).digest("hex");
    this.screenshots.set(sha, { bytes, mime: "image/png" });
    return {
      blob_sha256: sha,
      mime: "image/png",
      width,
      height,
      action: makeAction(
        session,
        "screenshot",
        ref || (fullPage ? "full_page" : "viewport"),
        page.guest.getURL() || session.url,
        captureFacts,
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

  private scheduleAutoFit(page: PageRecord, delayMs = 80): void {
    if (page.guest.isDestroyed()) {
      return;
    }
    if (page.autoFitTimer !== null) {
      clearTimeout(page.autoFitTimer);
    }
    page.autoFitTimer = setTimeout(() => {
      page.autoFitTimer = null;
      void this.applyAutoFit(page).catch(() => undefined);
    }, delayMs);
  }

  private async measureFitMetrics(page: PageRecord): Promise<{
    clientWidth: number;
    scrollWidth: number;
    innerHeight: number;
  }> {
    try {
      const value = await this.evaluate<{
        clientWidth: number;
        scrollWidth: number;
        innerHeight: number;
      }>(
        page,
        `({
          clientWidth: document.documentElement ? document.documentElement.clientWidth : window.innerWidth,
          scrollWidth: Math.max(
            document.documentElement ? document.documentElement.scrollWidth : 0,
            document.body ? document.body.scrollWidth : 0
          ),
          innerHeight: window.innerHeight
        })`,
      );
      if (
        value &&
        Number.isFinite(value.clientWidth) &&
        Number.isFinite(value.scrollWidth) &&
        value.clientWidth > 0 &&
        value.scrollWidth > 0
      ) {
        return value;
      }
    } catch {
      // The page is not measurable yet (e.g. navigating or error page).
    }
    return { clientWidth: 0, scrollWidth: 0, innerHeight: 0 };
  }

  /**
   * Adapt the page resolution to the mounted webview: keep the layout at the
   * requested base zoom, then shrink/expand the effective zoom until any
   * horizontal overflow fits the panel width. This makes wide or fixed-width
   * target pages fully visible when the browser opens or the panel resizes.
   * Explicit non-100% zoom choices and emulated viewport presets are preserved.
   */
  private async applyAutoFit(page: PageRecord): Promise<void> {
    if (page.autoFitTimer !== null) {
      clearTimeout(page.autoFitTimer);
      page.autoFitTimer = null;
    }
    if (
      page.guest.isDestroyed() ||
      page.lastError ||
      isErrorPageUrl(page.guest.getURL())
    ) {
      return;
    }
    if (page.guest.isLoading()) {
      this.scheduleAutoFit(page, 120);
      return;
    }
    if (page.emulatedViewport || page.manualZoom) {
      page.autoFitScale = 1;
      try {
        page.guest.setZoomFactor(page.zoomPercent / 100);
      } catch {
        // Ignore guests that are already gone.
      }
      return;
    }
    const baseZoom = Math.max(0.25, Math.min(3, page.zoomPercent / 100));
    try {
      page.guest.setZoomFactor(baseZoom);
    } catch {
      return;
    }
    await delay(40);
    let scale = 1;
    for (let pass = 0; pass < 3; pass += 1) {
      const metrics = await this.measureFitMetrics(page);
      if (!metrics.clientWidth || !metrics.scrollWidth) {
        scale = 1;
        break;
      }
      const overflow = metrics.scrollWidth > metrics.clientWidth + 1;
      const forceFit = page.fitWidth;
      if (!overflow && !forceFit) {
        break;
      }
      const ratio = metrics.clientWidth / metrics.scrollWidth;
      if (ratio >= 0.999) {
        break;
      }
      const nextScale = Math.max(
        0.25 / baseZoom,
        Math.min(3 / baseZoom, scale * ratio),
      );
      if (Math.abs(nextScale - scale) < 0.004) {
        scale = nextScale;
        break;
      }
      scale = nextScale;
      try {
        page.guest.setZoomFactor(baseZoom * scale);
      } catch {
        break;
      }
      await delay(45);
    }
    page.autoFitScale = scale;
    try {
      page.guest.setZoomFactor(baseZoom * scale);
    } catch {
      // Ignore guests that are already gone.
    }
  }

  private async syncViewport(
    sessionId: string,
    payload: Record<string, unknown>,
  ): Promise<void> {
    const width = Number(payload.width ?? 0);
    const height = Number(payload.height ?? 0);
    const fitWidth = payload.fitWidth === true;
    this.viewportPrefsBySession.set(sessionId, {
      width: Number.isFinite(width) ? width : 0,
      height: Number.isFinite(height) ? height : 0,
      fitWidth,
    });
    const page = this.pageFor(sessionId);
    if (!page || page.guest.isDestroyed()) {
      return;
    }
    page.fitWidth = fitWidth;
    this.scheduleAutoFit(page, 50);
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
      page.emulatedViewport = false;
      await dbg.sendCommand("Emulation.clearDeviceMetricsOverride", {});
      this.scheduleAutoFit(page, 60);
      return;
    }
    page.emulatedViewport = true;
    this.scheduleAutoFit(page, 0);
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
          last_error: null,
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
        await this.attachPage(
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
      case "network": {
        const sessionId = String(payload.sessionId ?? "");
        return {
          entries: clone(this.networkBySession.get(sessionId) ?? []),
          console: clone(this.consoleBySession.get(sessionId) ?? []),
        };
      }
      case "clearConsole": {
        const sessionId = String(payload.sessionId ?? "");
        this.consoleBySession.set(sessionId, []);
        return null;
      }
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
        return this.screenshot(
          String(payload.sessionId ?? ""),
          (payload.request ?? payload ?? {}) as Record<string, unknown>,
        );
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
          page.manualZoom = desired !== 100;
          page.autoFitScale = 1;
          page.guest.setZoomFactor(desired / 100);
          if (!page.manualZoom && !page.emulatedViewport) {
            this.scheduleAutoFit(page, 40);
          }
        }
        return { session_id: session.session_id, zoom_percent: desired };
      }
      case "syncViewport":
        await this.syncViewport(String(payload.sessionId ?? ""), payload);
        return null;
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
