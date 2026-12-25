/** How the workbench reaches its host. */
export type PlatformMode = "tauri" | "web";

/** Native window operations exposed by the desktop shell. */
export type WindowControlAction = "minimize" | "maximize" | "close" | "reload";

/** Outer rectangle of the workbench window in logical screen coordinates. */
export type WindowBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};

/** Severity level forwarded from the workbench into the desktop log file. */
export type WebviewLogLevel = "info" | "warn" | "error";

/**
 * Connection info for the local host, as the workbench consumes it. Adapters
 * translate their environment's own endpoint shape into these fields. The
 * token is held in memory by the caller and never written to persistent
 * browser storage.
 */
export type LocalHostEndpoint = {
  /** Host identity when the environment can report it. */
  host_id?: string;
  base_url: string;
  ws_url: string;
  token?: string;
};

/**
 * One host row of the tray status menu. Only these credential-free fields
 * cross the platform boundary; endpoint URLs and tokens stay in the workbench.
 */
export type TrayHostEntry = {
  hostId: string;
  displayName: string;
  active: boolean;
  enabled: boolean;
  pendingApprovals: number;
};

/** One recent-thread row of the tray status menu. */
export type TrayThreadEntry = {
  hostId: string;
  projectId: string;
  threadId: string;
  title: string;
  projectName: string;
};

/** Bounded, credential-free menu state the workbench publishes to the shell. */
export type TrayMenuModel = {
  hosts: TrayHostEntry[];
  totalPendingApprovals: number;
  recentThreads: TrayThreadEntry[];
};

/**
 * One row of the approval reminder popover. Only labels and ids cross the
 * native boundary; the shell truncates the list, labels stay untrimmed here.
 */
export type ApprovalPopoverEntry = {
  hostId: string;
  threadId: string;
  projectId: string | null;
  hostName: string;
  title: string;
  detail: string;
};

/** Session an approval reminder opens in the main window. */
export type ApprovalOpenTarget = {
  hostId: string;
  threadId: string;
  projectId: string | null;
};

/**
 * Action the desktop shell reports from its tray menu. Native items (`open`,
 * `about`, `quit`) are handled inside the shell; the rest are routed by the
 * workbench.
 */
export type TrayAction =
  | { kind: "open" }
  | { kind: "about" }
  | { kind: "quit" }
  | { kind: "host"; hostId: string }
  | { kind: "add_host" }
  | { kind: "thread"; hostId: string; projectId: string; threadId: string }
  | { kind: "settings" };

/**
 * Native runtime environment reported by the desktop shell. `os` is the
 * shell's `std::env::consts::OS` value (`macos`, `windows` or `linux`), `arch`
 * describes the running binary, while `appleSilicon` describes the hardware, so
 * an x86_64 build under Rosetta still reports Apple-Silicon hardware.
 */
export type DesktopEnvironment = {
  os: string;
  arch: string;
  appleSilicon: boolean;
};

/** One signed desktop update the shell reports as available. */
export type AppUpdateInfo = {
  currentVersion: string;
  version: string;
  date: string | null;
  releaseNotes: string | null;
};

/** Download progress of a desktop update, in bytes. */
export type AppUpdateProgress = {
  downloaded: number;
  contentLength: number | null;
};

/** One text file the operator wants to save, named by the workbench. */
export type SaveTextFileRequest = {
  suggestedName: string;
  content: string;
};

/** Exported `braid.*` localStorage state the Tauri bridge writes for Electron. */
export type DesktopUiState = {
  schemaVersion: 1;
  exportedAt: number;
  entries: Record<string, string>;
};

/** Persisted desktop notification preferences. */
export type NotificationPreferences = {
  banners: boolean;
  sound: boolean;
  quietFocused: boolean;
};

/**
 * Platform boundary between the workbench and its host environment. Native
 * desktop IPC stays behind the Tauri adapter.
 */
export interface Platform {
  readonly mode: PlatformMode;
  getLocalHostEndpoint(): Promise<LocalHostEndpoint>;
  pickDirectory(): Promise<string | null>;
  /** Opens the native picker for one external file or directory; `null` cancels. */
  pickExternalPath(kind: "file" | "directory"): Promise<string | null>;
  /** Saves text through the host; `null` means the operator cancelled. */
  saveTextFile(request: SaveTextFileRequest): Promise<string | null>;
  openInExternalEditor(path: string): Promise<void>;
  /** Shows a path in the operating system's file manager. */
  revealInFileManager(path: string): Promise<void>;
  /** Hands one validated `http`/`https` URL to the operating system's default browser. */
  openExternalUrl(url: string): Promise<void>;
  windowControl(action: WindowControlAction): Promise<void>;
  /** Read-only outer bounds of the workbench window for docking native Chrome. */
  getMainWindowBounds?(): Promise<WindowBounds | null>;
  updateTrayBadge(count: number | null): Promise<void>;
  /** Replaces the tray status menu content with the supplied model. */
  updateTrayMenu(model: TrayMenuModel): Promise<void>;
  /**
   * Subscribes to tray menu actions and resolves to a function that removes
   * the subscription.
   */
  onTrayAction(listener: (action: TrayAction) => void): Promise<() => void>;
  /** Replaces the approval reminder popover content and shows it. */
  showApprovalPopover(entries: ApprovalPopoverEntry[]): Promise<void>;
  /** Hides the approval reminder popover. */
  hideApprovalPopover(): Promise<void>;
  /**
   * Pauses the popover's auto-dismiss countdown while the pointer rests on it.
   */
  holdApprovalPopover(holding: boolean): Promise<void>;
  /** Reads the popover's current entries; empty means it is about to hide. */
  getApprovalPopoverState(): Promise<ApprovalPopoverEntry[]>;
  /**
   * Sizes the popover window to the height its card reports, so the transparent
   * rest of the window never covers another application's clicks.
   */
  resizeApprovalPopover(height: number): Promise<void>;
  /** Opens one popover entry in the main window. */
  openApprovalPopoverEntry(target: ApprovalOpenTarget): Promise<void>;
  /**
   * Subscribes to the shell's request that the workbench open one session and
   * resolves to a function that removes the subscription.
   */
  onApprovalOpen(
    listener: (target: ApprovalOpenTarget) => void,
  ): Promise<() => void>;
  /** Desktop-only runtime environment; absent in browser mode. */
  getDesktopEnvironment?(): Promise<DesktopEnvironment>;
  /** Checks the signed release feed; resolves to `null` when up to date. */
  checkAppUpdate?(): Promise<AppUpdateInfo | null>;
  /** Downloads and installs the last checked update, reporting byte progress. */
  downloadAndInstallAppUpdate?(
    onProgress?: (progress: AppUpdateProgress) => void,
  ): Promise<void>;
  /** Forwards a bounded frontend diagnostic entry to the shell's redacted log. */
  logWebview?(
    level: WebviewLogLevel,
    message: string,
    detail?: string,
  ): Promise<void>;
  /** Relaunches the desktop shell after an install. */
  relaunchApp?(): Promise<void>;
  /** Reads the persisted desktop notification preferences; absent in browser mode. */
  getNotificationPreferences?(): Promise<NotificationPreferences>;
  /** Persists desktop notification preferences; resolves to the stored value. */
  setNotificationPreferences?(
    preferences: NotificationPreferences,
  ): Promise<NotificationPreferences>;
  /** Bridge-only export of local UI state for the Electron migration. */
  exportDesktopUiState?(state: DesktopUiState): Promise<void>;
}
