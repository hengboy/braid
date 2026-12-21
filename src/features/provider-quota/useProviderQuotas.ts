import type { ProviderQuotasResponse } from "@braid/protocol-ts";
import {
  QueryClient,
  QueryClientContext,
  useQuery,
} from "@tanstack/react-query";
import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { nextAutoRefreshAt } from "./quotaFormat";
import type { ProviderQuotaHttp } from "./types";

const QUERY_STALE_MS = 60_000;
const BACKOFF_SECONDS = [60, 120, 240, 480, 600] as const;

let fallbackQueryClient: QueryClient | null = null;

/**
 * Bare component tests render the composer outside `QueryClientProvider`; the
 * hook still needs a client, and quotas stay disabled there.
 */
function getFallbackQueryClient(): QueryClient {
  if (!fallbackQueryClient) {
    fallbackQueryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
  }
  return fallbackQueryClient;
}

export function providerQuotaQueryKey(hostId: string) {
  return [hostId, "provider_quotas"] as const;
}

export type UseProviderQuotasArgs = {
  hostId: string;
  http?: ProviderQuotaHttp;
  enabled: boolean;
};

export type ProviderQuotasController = {
  data: ProviderQuotasResponse | undefined;
  isPending: boolean;
  isLoading: boolean;
  isError: boolean;
  error: unknown;
  refetch: () => Promise<unknown>;
  refresh: (providerId?: string) => Promise<void>;
  refreshing: boolean;
  refreshFailed: boolean;
  nowMs: number;
  active: boolean;
};

/**
 * Reads official plan quotas for one local host with a 60 s cache reuse,
 * schedules the host's own `next_refresh_at` only while the surface is
 * visible, backs off after network failures, and performs manual refreshes
 * that probe immediately without waiting for the cache cooldown.
 */
export function useProviderQuotas({
  hostId,
  http,
  enabled,
}: UseProviderQuotasArgs): ProviderQuotasController {
  const contextClient = useContext(QueryClientContext);
  const queryClient = contextClient ?? getFallbackQueryClient();
  const active = enabled && typeof http?.getProviderQuotas === "function";
  const queryKey = providerQuotaQueryKey(hostId);

  const query = useQuery(
    {
      queryKey,
      queryFn: async () => {
        if (typeof http?.getProviderQuotas !== "function") {
          throw new Error("Provider quotas are unavailable on this host.");
        }
        return http.getProviderQuotas();
      },
      enabled: active,
      staleTime: QUERY_STALE_MS,
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
      retry: false,
    },
    queryClient,
  );

  const refetchRef = useRef(query.refetch);
  refetchRef.current = query.refetch;
  const backoffRef = useRef(0);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [refreshing, setRefreshing] = useState(false);
  const [refreshFailed, setRefreshFailed] = useState(false);
  const refreshingRef = useRef(false);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    setNowMs(Date.now());
    const timer = setInterval(() => setNowMs(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [enabled]);

  const nextAtMs = active && query.data ? nextAutoRefreshAt(query.data) : null;

  useEffect(() => {
    if (!active || nextAtMs === null) {
      return;
    }
    const delay = Math.max(1000, nextAtMs - Date.now());
    const timer = setTimeout(() => {
      void refetchRef.current();
    }, delay);
    return () => clearTimeout(timer);
  }, [active, nextAtMs]);

  const failureCount = query.failureCount;
  const queryFailed = query.isError;

  useEffect(() => {
    if (!active) {
      return;
    }
    if (!queryFailed) {
      backoffRef.current = 0;
      return;
    }
    const index = Math.min(backoffRef.current, BACKOFF_SECONDS.length - 1);
    const delay = (BACKOFF_SECONDS[index] ?? 600) * 1000;
    backoffRef.current = Math.min(
      backoffRef.current + 1,
      BACKOFF_SECONDS.length - 1,
    );
    const timer = setTimeout(() => {
      void refetchRef.current();
    }, delay);
    return () => clearTimeout(timer);
  }, [active, queryFailed, failureCount]);

  const refresh = useCallback(
    async (providerId?: string) => {
      if (typeof http?.refreshProviderQuotas !== "function") {
        return;
      }
      if (refreshingRef.current) {
        return;
      }
      refreshingRef.current = true;
      setRefreshing(true);
      setRefreshFailed(false);
      try {
        const next = await http.refreshProviderQuotas(providerId);
        queryClient.setQueryData(providerQuotaQueryKey(hostId), next);
        backoffRef.current = 0;
      } catch {
        setRefreshFailed(true);
      } finally {
        refreshingRef.current = false;
        setRefreshing(false);
      }
    },
    [hostId, http, queryClient],
  );

  return {
    data: query.data,
    isPending: query.isPending,
    isLoading: active && query.isPending,
    isError: query.isError,
    error: query.error,
    refetch: query.refetch,
    refresh,
    refreshing,
    refreshFailed,
    nowMs,
    active,
  };
}
