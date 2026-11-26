/** How the workbench reaches its host. */
export type PlatformMode = "tauri" | "web";

/** Native window operations exposed by the desktop shell. */
export type WindowControlAction = "minimize" | "maximize" | "close";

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
 * Platform boundary between the workbench and its host environment. Native
 * desktop IPC stays behind the Tauri adapter.
 */
export interface Platform {
  readonly mode: PlatformMode;
  getLocalHostEndpoint(): Promise<LocalHostEndpoint>;
  pickDirectory(): Promise<string | null>;
  openInExternalEditor(path: string): Promise<void>;
  windowControl(action: WindowControlAction): Promise<void>;
  updateTrayBadge(count: number | null): Promise<void>;
}
