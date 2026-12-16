import type { BraidState, BraidStoreApi } from "@braid/client-runtime";
import { useCallback, useRef, useSyncExternalStore } from "react";

/**
 * Subscribes one component to a selected slice of the client store. A slice is
 * re-rendered only when its selected value changes under `equality`, so a
 * high-frequency update to another host, thread or hot turn never reaches this
 * subscriber. The cached snapshot keeps `useSyncExternalStore` stable when the
 * selector returns an equivalent fresh value.
 */
export function useBraidSlice<T>(
  store: Pick<BraidStoreApi, "subscribe" | "getState">,
  selector: (state: BraidState) => T,
  equality: (left: T, right: T) => boolean = Object.is,
): T {
  const selectorRef = useRef(selector);
  selectorRef.current = selector;
  const equalityRef = useRef(equality);
  equalityRef.current = equality;
  const cache = useRef<{
    state: BraidState;
    selector: (state: BraidState) => T;
    value: T;
  } | null>(null);

  const getSnapshot = useCallback(() => {
    const state = store.getState();
    const currentSelector = selectorRef.current;
    const cached = cache.current;
    if (
      cached &&
      cached.state === state &&
      cached.selector === currentSelector
    ) {
      return cached.value;
    }
    const next = currentSelector(state);
    if (cached && equalityRef.current(cached.value, next)) {
      cache.current = {
        state,
        selector: currentSelector,
        value: cached.value,
      };
      return cached.value;
    }
    cache.current = { state, selector: currentSelector, value: next };
    return next;
  }, [store]);

  return useSyncExternalStore(store.subscribe, getSnapshot, getSnapshot);
}
