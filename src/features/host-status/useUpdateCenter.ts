import {
  asRecord,
  resolveUpdateChecksPreferences,
  type UpdateChecksPreferences,
} from "@braid/client-runtime";
import type {
  HostDescriptor,
  ProviderUpdateCheck,
  UpdateAvailability,
  UpdateJob,
} from "@braid/protocol-ts";
import { useCallback, useEffect, useRef, useState } from "react";
import { describeError } from "@/lib/errors";
import { type Translate, type TranslationVars, useT } from "@/lib/i18n";
import { providerFallbackName } from "@/lib/providers";

type SourceError = {
  kind: "source";
  source: string;
  vars?: TranslationVars;
};

type LocalizedError =
  | SourceError
  | {
      kind: "raw";
      text: string;
    };

/** A Braid-owned update error that is translated when it is rendered. */
class UpdateErrorMessage extends Error {
  readonly source: string;
  readonly vars?: TranslationVars;

  constructor(source: string, vars?: TranslationVars) {
    super(source);
    this.name = "UpdateErrorMessage";
    this.source = source;
    this.vars = vars;
  }
}

/** Keeps Braid-owned errors as source keys and host errors verbatim. */
function toLocalizedError(error: unknown): LocalizedError | null {
  if (error instanceof UpdateErrorMessage) {
    return error.vars === undefined
      ? { kind: "source", source: error.source }
      : { kind: "source", source: error.source, vars: error.vars };
  }
  const text = describeError(error, "");
  return text.length > 0 ? { kind: "raw", text } : null;
}

function resolveLocalizedError(
  error: LocalizedError | null,
  t: Translate,
): string | null {
  if (error === null) {
    return null;
  }
  return error.kind === "source" ? t(error.source, error.vars) : error.text;
}

function resolveMessage(error: LocalizedError, t: Translate): string {
  return error.kind === "source" ? t(error.source, error.vars) : error.text;
}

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
  /** Full provider rows for update surfaces, including unsupported entries. */
  rows: ProviderUpdateRow[];
  /** Providers with an actually available update. */
  behindProviders: ProviderUpdateRow[];
  checking: boolean;
  checkError: string | null;
  providerJob: UpdateJob | null;
  providerError: string | null;
  startError: ProviderStartError | null;
  runningProviderId: string | null;
  checkProviders: () => Promise<void>;
  startProviderUpdate: (
    check: ProviderUpdateCheck,
  ) => Promise<ProviderUpdateOutcome>;
};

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
    throw new UpdateErrorMessage(
      "The provider update check returned an invalid result.",
    );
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
    throw new UpdateErrorMessage(
      "The provider update start returned an invalid result.",
    );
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
  throw new UpdateErrorMessage(
    "The provider update start returned an invalid result.",
  );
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
    throw new UpdateErrorMessage(
      "The provider update status returned an invalid result.",
    );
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

/** True when two parsed jobs carry identical polled fields. */
function sameUpdateJob(prev: UpdateJob | null, next: UpdateJob): boolean {
  return (
    prev !== null &&
    prev.job_id === next.job_id &&
    prev.provider_id === next.provider_id &&
    prev.status === next.status &&
    prev.output_tail === next.output_tail &&
    prev.restart_advisory === next.restart_advisory
  );
}

function startMessage(reason: string): SourceError {
  switch (reason) {
    case "busy":
      return {
        kind: "source",
        source: "Another provider update is already running (busy).",
      };
    case "digest_mismatch":
      return {
        kind: "source",
        source:
          "The update command changed since it was checked (digest mismatch). Check again before updating.",
      };
    case "not_ready":
      return {
        kind: "source",
        source: "This provider is not ready for an update.",
      };
    case "unsupported":
      return {
        kind: "source",
        source: "This provider does not support updates.",
      };
    default:
      return {
        kind: "source",
        source: "The update could not start ({reason}).",
        vars: { reason },
      };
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
        : providerFallbackName(provider.provider_id);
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
        names.get(check.provider_id) ?? providerFallbackName(check.provider_id),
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
 * Provider update state for exactly one active host. Every check and job
 * answer is tied to a sequence number, so a late reply from a previous host or
 * an earlier attempt can never overwrite the current host's surfaces.
 */
export function useUpdateCenter(
  client: UpdateCenterClient,
  descriptor: HostDescriptor | undefined,
  updateChecks?: UpdateChecksPreferences,
  hostConnected?: boolean,
): UpdateCenter {
  const connected = hostConnected ?? descriptor !== undefined;
  const { enabled: updateChecksEnabled, intervalHours } =
    resolveUpdateChecksPreferences(updateChecks);
  const t = useT();
  const [checks, setChecks] = useState<ProviderUpdateCheck[] | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkError, setCheckError] = useState<LocalizedError | null>(null);
  const [providerJob, setProviderJob] = useState<UpdateJob | null>(null);
  const [providerError, setProviderError] = useState<LocalizedError | null>(
    null,
  );
  const [startError, setStartError] = useState<{
    providerId: string;
    error: LocalizedError;
  } | null>(null);
  const [runningProviderIds, setRunningProviderIds] = useState<string[]>([]);
  const sequence = useRef(0);
  const runningProvidersRef = useRef<Set<string>>(new Set());
  const checkingRef = useRef(false);

  const setProviderRunning = useCallback(
    (providerId: string, running: boolean) => {
      if (running) {
        runningProvidersRef.current.add(providerId);
      } else {
        runningProvidersRef.current.delete(providerId);
      }
      setRunningProviderIds(Array.from(runningProvidersRef.current));
    },
    [],
  );

  const checkProviders = useCallback(async () => {
    if (checkingRef.current || runningProvidersRef.current.size > 0) {
      return;
    }
    sequence.current += 1;
    const seq = sequence.current;
    checkingRef.current = true;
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
      // A check that fails without a message stays silent instead of showing
      // generic request copy.
      setCheckError(toLocalizedError(error));
    } finally {
      if (seq === sequence.current) {
        checkingRef.current = false;
        setChecking(false);
      }
    }
  }, [client]);

  // Every host owns its own update answers. A host change resets the surfaces
  // without checking; the check below waits for the connection.
  useEffect(() => {
    sequence.current += 1;
    setChecks(null);
    checkingRef.current = false;
    setChecking(false);
    setCheckError(null);
    setProviderJob(null);
    setProviderError(null);
    setStartError(null);
    runningProvidersRef.current = new Set();
    setRunningProviderIds([]);
    return () => {
      sequence.current += 1;
    };
  }, [client]);

  // The mount check waits for the host connection and reruns after a
  // reconnect; calling the RPC client before its socket is open would reject
  // with "rpc client is not connected" and leave every version unknown.
  useEffect(() => {
    if (!connected) {
      return;
    }
    void checkProviders();
  }, [client, connected, checkProviders]);

  // While mounted, an enabled schedule re-checks on the chosen cadence. The
  // mount check above counts as the launch check; the timer only re-runs it.
  // A tick while a check is still in flight is skipped inside checkProviders.
  useEffect(() => {
    if (!updateChecksEnabled || !connected) {
      return;
    }
    const timer = setInterval(
      () => {
        void checkProviders();
      },
      intervalHours * 60 * 60 * 1000,
    );
    return () => {
      clearInterval(timer);
    };
  }, [checkProviders, connected, intervalHours, updateChecksEnabled]);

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
        const parsed = parseJob(result);
        latest = parsed;
        setProviderJob((prev) => (sameUpdateJob(prev, parsed) ? prev : parsed));
        if (latest.status !== "running") {
          return latest;
        }
        await delay(500);
      }
    },
    [client],
  );

  const startProviderUpdate = useCallback(
    async (check: ProviderUpdateCheck): Promise<ProviderUpdateOutcome> => {
      if (
        checkingRef.current ||
        runningProvidersRef.current.has(check.provider_id)
      ) {
        const error: LocalizedError = {
          kind: "source",
          source: "Another provider update is already running.",
        };
        const message = resolveMessage(error, t);
        setStartError({ providerId: check.provider_id, error });
        return { ok: false, job: null, error: message };
      }
      if (
        check.availability !== "available" ||
        !check.command ||
        !check.command_digest
      ) {
        const error: LocalizedError = {
          kind: "source",
          source: "This provider has no confirmed update command.",
        };
        const message = resolveMessage(error, t);
        setStartError({ providerId: check.provider_id, error });
        return { ok: false, job: null, error: message };
      }
      const seq = sequence.current;
      setStartError(null);
      setProviderError(null);
      setProviderJob(null);
      setProviderRunning(check.provider_id, true);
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
          const error = startMessage(start.reason);
          const message = resolveMessage(error, t);
          setStartError({ providerId: check.provider_id, error });
          setProviderRunning(check.provider_id, false);
          return { ok: false, job: null, error: message };
        }
        const job = await pollJob(start.job_id, seq);
        if (seq !== sequence.current) {
          return { ok: false, job, error: null };
        }
        setProviderRunning(check.provider_id, false);
        return {
          ok: job?.status === "succeeded",
          job,
          error: job?.status === "failed" ? job.output_tail : null,
        };
      } catch (error) {
        const localized = toLocalizedError(error);
        if (seq === sequence.current) {
          setProviderError(localized);
          setProviderRunning(check.provider_id, false);
        }
        return {
          ok: false,
          job: null,
          error: resolveLocalizedError(localized, t),
        };
      }
    },
    [client, pollJob, setProviderRunning, t],
  );

  const rows = providerRows(descriptor, checks);
  const behindProviders = rows.filter(
    (row) => row.availability === "available",
  );
  const resolvedStartError: ProviderStartError | null =
    startError === null
      ? null
      : {
          providerId: startError.providerId,
          message: resolveMessage(startError.error, t),
        };

  return {
    checks,
    rows,
    behindProviders,
    checking,
    checkError: resolveLocalizedError(checkError, t),
    providerJob,
    providerError: resolveLocalizedError(providerError, t),
    startError: resolvedStartError,
    runningProviderId: runningProviderIds[0] ?? null,
    checkProviders,
    startProviderUpdate,
  };
}
