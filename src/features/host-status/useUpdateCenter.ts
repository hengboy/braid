import type {
  HostDescriptor,
  ProviderUpdateCheck,
  UpdateAvailability,
  UpdateJob,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useRef, useState } from "react";
import type { AppUpdateInfo, DesktopEnvironment } from "@/platform";
import { getPlatform, platformMode } from "@/platform";

/** One provider row of the update surfaces, with its display label. */
export type ProviderUpdateRow = ProviderUpdateCheck & {
  display_name: string;
};

/** Outcome of one started provider update, including its final job. */
export type ProviderUpdateOutcome = {
  ok: boolean;
  job: UpdateJob | null;
  error: string | null;
};

/** A rejected `provider_update_start` and the message shown for it. */
export type ProviderStartError = {
  providerId: string;
  message: string;
};

type UpdateCenterClient = {
  hostId: string;
  submit: (command: Record<string, unknown>) => Promise<unknown>;
};

export type UpdateCenter = {
  /** Latest normalized provider check rows; null before the first answer. */
  checks: ProviderUpdateCheck[] | null;
  /** Providers with an actually available update. */
  behindProviders: ProviderUpdateRow[];
  checking: boolean;
  checkError: string | null;
  providerJob: UpdateJob | null;
  providerError: string | null;
  startError: ProviderStartError | null;
  runningProviderId: string | null;
  environment: DesktopEnvironment | null;
  environmentError: string | null;
  appUpdate: AppUpdateInfo | null;
  appUpdateError: string | null;
  appInstalling: boolean;
  appInstalled: boolean;
  appProgress: number | null;
  everythingRunning: boolean;
  everythingError: string | null;
  checkProviders: () => Promise<void>;
  startProviderUpdate: (
    check: ProviderUpdateCheck,
  ) => Promise<ProviderUpdateOutcome>;
  installAppUpdate: () => Promise<boolean>;
  relaunchApp: () => Promise<void>;
  runUpdateEverything: (providers: ProviderUpdateRow[]) => Promise<boolean>;
  clearEverythingError: () => void;
};

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** Reads a bare DTO, or the `data` member of a command envelope. */
function unwrapResult(value: unknown): unknown {
  const record = asRecord(value);
  if (
    record &&
    typeof record.command_id === "string" &&
    Object.hasOwn(record, "data")
  ) {
    return record.data;
  }
  return value;
}

function describeError(error: unknown): string {
  if (error instanceof Error && error.message.length > 0) {
    return error.message;
  }
  const record = asRecord(error);
  const message = record?.message;
  return typeof message === "string" && message.length > 0
    ? message
    : "The request failed.";
}

function availability(value: unknown): UpdateAvailability {
  return value === "available" ||
    value === "up_to_date" ||
    value === "unsupported"
    ? value
    : "unknown";
}

function parseCheck(value: unknown): ProviderUpdateCheck[] {
  const record = asRecord(unwrapResult(value));
  const providers = record?.providers;
  if (!Array.isArray(providers)) {
    throw new Error("The provider update check returned an invalid result.");
  }
  return providers.flatMap((entry) => {
    const row = asRecord(entry);
    if (!row || typeof row.provider_id !== "string") {
      return [];
    }
    return [
      {
        provider_id: row.provider_id,
        installed_version:
          typeof row.installed_version === "string"
            ? row.installed_version
            : null,
        latest_version:
          typeof row.latest_version === "string" ? row.latest_version : null,
        availability: availability(row.availability),
        command: typeof row.command === "string" ? row.command : null,
        command_digest:
          typeof row.command_digest === "string" ? row.command_digest : null,
      },
    ];
  });
}

type ParsedStart =
  | { status: "accepted"; job_id: string }
  | { status: "rejected"; reason: string };

function parseStart(value: unknown): ParsedStart {
  const record = asRecord(unwrapResult(value));
  if (!record) {
    throw new Error("The provider update start returned an invalid result.");
  }
  if (record.status === "accepted" && typeof record.job_id === "string") {
    return { status: "accepted", job_id: record.job_id };
  }
  if (record.status === "rejected") {
    return {
      status: "rejected",
      reason: typeof record.reason === "string" ? record.reason : "unavailable",
    };
  }
  throw new Error("The provider update start returned an invalid result.");
}

function parseJob(value: unknown): UpdateJob {
  const record = asRecord(unwrapResult(value));
  if (
    !record ||
    typeof record.job_id !== "string" ||
    typeof record.provider_id !== "string" ||
    (record.status !== "running" &&
      record.status !== "succeeded" &&
      record.status !== "failed" &&
      record.status !== "unknown")
  ) {
    throw new Error("The provider update status returned an invalid result.");
  }
  return {
    job_id: record.job_id,
    provider_id: record.provider_id,
    status: record.status,
    output_tail:
      typeof record.output_tail === "string" ? record.output_tail : "",
    restart_advisory:
      typeof record.restart_advisory === "string"
        ? record.restart_advisory
        : null,
  };
}

function startMessage(reason: string): string {
  switch (reason) {
    case "busy":
      return "Another provider update is already running (busy).";
    case "digest_mismatch":
      return "The update command changed since it was checked (digest mismatch). Check again before updating.";
    case "not_ready":
      return "This provider is not ready for an update.";
    case "unsupported":
      return "This provider does not support updates.";
    default:
      return `The update could not start (${reason}).`;
  }
}

function fallbackName(providerId: string): string {
  switch (providerId) {
    case "codex":
      return "Codex";
    case "claude":
      return "Claude Code";
    case "claude_sdk":
      return "Claude SDK";
    case "opencode":
      return "OpenCode";
    default:
      return providerId;
  }
}

function providerRows(
  descriptor: HostDescriptor | undefined,
  checks: ProviderUpdateCheck[] | null,
): ProviderUpdateRow[] {
  const names = new Map<string, string>();
  for (const provider of descriptor?.available_providers ?? []) {
    names.set(provider.provider_id, provider.display_name);
  }
  const byId = new Map<string, ProviderUpdateCheck>();
  for (const check of checks ?? []) {
    byId.set(check.provider_id, check);
  }
  const rows: ProviderUpdateRow[] = [];
  for (const provider of descriptor?.available_providers ?? []) {
    const check = byId.get(provider.provider_id);
    const displayName =
      provider.display_name.length > 0
        ? provider.display_name
        : fallbackName(provider.provider_id);
    rows.push({
      provider_id: provider.provider_id,
      display_name: displayName,
      installed_version: check?.installed_version ?? null,
      latest_version: check?.latest_version ?? null,
      availability: check?.availability ?? "unknown",
      command: check?.command ?? null,
      command_digest: check?.command_digest ?? null,
    });
    byId.delete(provider.provider_id);
  }
  for (const check of byId.values()) {
    rows.push({
      ...check,
      display_name:
        names.get(check.provider_id) ?? fallbackName(check.provider_id),
    });
  }
  return rows;
}

let commandCounter = 0;

function nextCommandId(kind: string): string {
  commandCounter += 1;
  return `${kind}-${Date.now()}-${commandCounter}`;
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

/**
 * Provider and desktop app update state for exactly one active host. Every
 * check, job and progress answer is tied to a sequence number, so a late reply
 * from a previous host or an earlier attempt can never overwrite the current
 * host's surfaces.
 */
export function useUpdateCenter(
  client: UpdateCenterClient,
  descriptor: HostDescriptor | undefined,
): UpdateCenter {
  const [checks, setChecks] = useState<ProviderUpdateCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [providerJob, setProviderJob] = useState<UpdateJob | null>(null);
  const [providerError, setProviderError] = useState<string | null>(null);
  const [startError, setStartError] = useState<ProviderStartError | null>(null);
  const [runningProviderId, setRunningProviderId] = useState<string | null>(
    null,
  );
  const [environment, setEnvironment] = useState<DesktopEnvironment | null>(
    null,
  );
  const [environmentError, setEnvironmentError] = useState<string | null>(null);
  const [appUpdate, setAppUpdate] = useState<AppUpdateInfo | null>(null);
  const [appUpdateError, setAppUpdateError] = useState<string | null>(null);
  const [appInstalling, setAppInstalling] = useState(false);
  const [appInstalled, setAppInstalled] = useState(false);
  const [appProgress, setAppProgress] = useState<number | null>(null);
  const [everythingRunning, setEverythingRunning] = useState(false);
  const [everythingError, setEverythingError] = useState<string | null>(null);
  const sequence = useRef(0);

  const checkProviders = useCallback(async () => {
    sequence.current += 1;
    const seq = sequence.current;
    setChecking(true);
    setCheckError(null);
    try {
      const result = await client.submit({
        method: "provider_update_check",
        command_id: nextCommandId("provider-update-check"),
      });
      if (seq !== sequence.current) {
        return;
      }
      setChecks(parseCheck(result));
    } catch (error) {
      if (seq !== sequence.current) {
        return;
      }
      setChecks(null);
      setCheckError(describeError(error));
    } finally {
      if (seq === sequence.current) {
        setChecking(false);
      }
    }
  }, [client]);

  // Every host owns its own update answers. A host change resets the surfaces
  // and immediately checks the newly selected host.
  useEffect(() => {
    sequence.current += 1;
    setChecks(null);
    setChecking(false);
    setCheckError(null);
    setProviderJob(null);
    setProviderError(null);
    setStartError(null);
    setRunningProviderId(null);
    setAppUpdate(null);
    setAppUpdateError(null);
    setAppInstalling(false);
    setAppInstalled(false);
    setAppProgress(null);
    setEverythingRunning(false);
    setEverythingError(null);
    void checkProviders();
    return () => {
      sequence.current += 1;
    };
  }, [client, checkProviders]);

  // Desktop environment and the signed release feed are optional platform
  // capabilities. Browser mode never probes them, so no app update chrome can
  // appear there even if the browser reaches a desktop host.
  useEffect(() => {
    if (platformMode !== "tauri") {
      setEnvironment(null);
      setEnvironmentError(null);
      setAppUpdate(null);
      setAppUpdateError(null);
      return;
    }
    let active = true;
    void getPlatform()
      .then(async (platform) => {
        try {
          const env = await platform.getDesktopEnvironment?.();
          if (active && env) {
            setEnvironment(env);
          }
        } catch (error) {
          if (active) {
            setEnvironmentError(describeError(error));
          }
        }
        try {
          const update = await platform.checkAppUpdate?.();
          if (active) {
            setAppUpdate(update ?? null);
          }
        } catch (error) {
          if (active) {
            setAppUpdateError(describeError(error));
          }
        }
      })
      .catch((error: unknown) => {
        if (active) {
          setAppUpdateError(describeError(error));
        }
      });
    return () => {
      active = false;
    };
  }, [client.hostId]);

  const pollJob = useCallback(
    async (jobId: string, seq: number): Promise<UpdateJob | null> => {
      let latest: UpdateJob | null = null;
      for (;;) {
        if (seq !== sequence.current) {
          return latest;
        }
        const result = await client.submit({
          method: "provider_update_status",
          job_id: jobId,
          command_id: nextCommandId("provider-update-status"),
        });
        if (seq !== sequence.current) {
          return latest;
        }
        latest = parseJob(result);
        setProviderJob(latest);
        if (latest.status !== "running") {
          return latest;
        }
        await delay(250);
      }
    },
    [client],
  );

  const startProviderUpdate = useCallback(
    async (check: ProviderUpdateCheck): Promise<ProviderUpdateOutcome> => {
      if (
        check.availability !== "available" ||
        !check.command ||
        !check.command_digest
      ) {
        const message = "This provider has no confirmed update command.";
        setStartError({ providerId: check.provider_id, message });
        return { ok: false, job: null, error: message };
      }
      sequence.current += 1;
      const seq = sequence.current;
      setStartError(null);
      setProviderError(null);
      setProviderJob(null);
      setRunningProviderId(check.provider_id);
      try {
        const start = parseStart(
          await client.submit({
            method: "provider_update_start",
            provider_id: check.provider_id,
            command_digest: check.command_digest,
            command_id: nextCommandId("provider-update-start"),
          }),
        );
        if (seq !== sequence.current) {
          return { ok: false, job: null, error: null };
        }
        if (start.status === "rejected") {
          const message = startMessage(start.reason);
          setStartError({ providerId: check.provider_id, message });
          setRunningProviderId(null);
          return { ok: false, job: null, error: message };
        }
        const job = await pollJob(start.job_id, seq);
        if (seq !== sequence.current) {
          return { ok: false, job, error: null };
        }
        setRunningProviderId(null);
        return {
          ok: job?.status === "succeeded",
          job,
          error: job?.status === "failed" ? job.output_tail : null,
        };
      } catch (error) {
        const message = describeError(error);
        if (seq === sequence.current) {
          setProviderError(message);
          setRunningProviderId(null);
        }
        return { ok: false, job: null, error: message };
      }
    },
    [client, pollJob],
  );

  const installAppUpdate = useCallback(async (): Promise<boolean> => {
    setAppUpdateError(null);
    setAppInstalling(true);
    setAppInstalled(false);
    setAppProgress(0);
    try {
      const platform = await getPlatform();
      if (!platform.downloadAndInstallAppUpdate) {
        throw new Error("App updates are unavailable in this environment.");
      }
      await platform.downloadAndInstallAppUpdate((progress) => {
        setAppProgress(
          progress.contentLength && progress.contentLength > 0
            ? Math.min(
                100,
                Math.round(
                  (progress.downloaded / progress.contentLength) * 100,
                ),
              )
            : null,
        );
      });
      setAppInstalled(true);
      return true;
    } catch (error) {
      setAppUpdateError(describeError(error));
      return false;
    } finally {
      setAppInstalling(false);
    }
  }, []);

  const relaunchApp = useCallback(async () => {
    try {
      const platform = await getPlatform();
      await platform.relaunchApp?.();
    } catch (error) {
      setAppUpdateError(describeError(error));
    }
  }, []);

  const runUpdateEverything = useCallback(
    async (providers: ProviderUpdateRow[]): Promise<boolean> => {
      setEverythingError(null);
      setEverythingRunning(true);
      try {
        for (const provider of providers) {
          const outcome = await startProviderUpdate(provider);
          if (!outcome.ok) {
            setEverythingError(
              outcome.error?.trim() ||
                outcome.job?.output_tail.trim() ||
                `${provider.display_name} could not be updated.`,
            );
            return false;
          }
        }
        if (!appUpdate) {
          return true;
        }
        const installed = await installAppUpdate();
        if (!installed) {
          setEverythingError("The desktop app update could not be installed.");
          return false;
        }
        return true;
      } finally {
        setEverythingRunning(false);
      }
    },
    [appUpdate, installAppUpdate, startProviderUpdate],
  );

  const rows = providerRows(descriptor, checks);
  const behindProviders = rows.filter(
    (row) => row.availability === "available",
  );

  return {
    checks,
    behindProviders,
    checking,
    checkError,
    providerJob,
    providerError,
    startError,
    runningProviderId,
    environment,
    environmentError,
    appUpdate,
    appUpdateError,
    appInstalling,
    appInstalled,
    appProgress,
    everythingRunning,
    everythingError,
    checkProviders,
    startProviderUpdate,
    installAppUpdate,
    relaunchApp,
    runUpdateEverything,
    clearEverythingError: () => setEverythingError(null),
  };
}
