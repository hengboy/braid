/** Wire shapes shared by the Electron main process, preload and sidecar. */

export type LocalHostEndpointWire = {
  host_id: string;
  ws_url: string;
  http_url: string;
  session_token: string;
  proxy_url: string;
};

export type DesktopEnvironmentWire = {
  os: string;
  arch: string;
  apple_silicon: boolean;
};

export type HostDescriptorWire = {
  host_id: string;
  display_name: string;
  protocol_version: number;
  [key: string]: unknown;
};

export type NotificationPreferences = {
  banners: boolean;
  sound: boolean;
  quietFocused: boolean;
};

export type SidecarReady = {
  type: "ready";
  endpoint: LocalHostEndpointWire;
  descriptor: HostDescriptorWire;
  desktop_environment: DesktopEnvironmentWire;
  desktop_preferences: NotificationPreferences;
};

export type NotificationDraft = {
  title: string;
  body: string;
  sound: string | null;
};

export type SidecarStatus = {
  has_active_turn: boolean;
  has_running_pty: boolean;
  runtime_is_shutdown: boolean;
  window_focused: boolean;
};

export type TrayHostEntry = {
  hostId: string;
  displayName: string;
  active: boolean;
  enabled: boolean;
  pendingApprovals: number;
};

export type TrayThreadEntry = {
  hostId: string;
  projectId: string;
  threadId: string;
  title: string;
  projectName: string;
};

export type TrayMenuModel = {
  hosts: TrayHostEntry[];
  totalPendingApprovals: number;
  recentThreads: TrayThreadEntry[];
};

export type TrayAction =
  | { kind: "open" }
  | { kind: "about" }
  | { kind: "quit" }
  | { kind: "host"; hostId: string }
  | { kind: "add_host" }
  | { kind: "thread"; hostId: string; projectId: string; threadId: string }
  | { kind: "settings" };

export type PopoverEntry = {
  hostId: string;
  threadId: string;
  projectId: string | null;
  hostName: string;
  title: string;
  detail: string;
};

export type ApprovalOpenTarget = {
  hostId: string;
  threadId: string;
  projectId: string | null;
};

export type AppUpdateInfo = {
  currentVersion: string;
  version: string;
  date: string | null;
  releaseNotes: string | null;
};

export type AppUpdateProgress = {
  downloaded: number;
  contentLength: number | null;
};

export type WindowBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};
