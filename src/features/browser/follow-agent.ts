import { useCallback, useEffect, useState } from "react";

/** Local preference controlling whether agent browser activity may follow focus. */
export const BROWSER_FOLLOW_AGENT_STORAGE_KEY = "braid.browser.followAgent";
export const BROWSER_FOLLOW_AGENT_EVENT = "braid:browser-follow-agent-changed";

/** Reads the follow preference; defaults to on when unset or unreadable. */
export function readBrowserFollowAgent(): boolean {
  if (typeof window === "undefined") {
    return true;
  }
  try {
    const stored = window.localStorage.getItem(
      BROWSER_FOLLOW_AGENT_STORAGE_KEY,
    );
    if (stored === null) {
      return true;
    }
    return stored !== "false";
  } catch {
    return true;
  }
}

/** Persists the follow preference and notifies listeners in this window. */
export function writeBrowserFollowAgent(enabled: boolean): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(
      BROWSER_FOLLOW_AGENT_STORAGE_KEY,
      enabled ? "true" : "false",
    );
  } catch {
    // Storage can be unavailable; the in-memory event still updates listeners.
  }
  window.dispatchEvent(
    new CustomEvent(BROWSER_FOLLOW_AGENT_EVENT, { detail: enabled }),
  );
}

/** Shared follow preference state synchronized across components via a window event. */
export function useBrowserFollowAgent(): {
  followAgent: boolean;
  setFollowAgent: (enabled: boolean) => void;
} {
  const [followAgent, setFollowAgentState] = useState<boolean>(() =>
    readBrowserFollowAgent(),
  );
  useEffect(() => {
    const onChanged = () => {
      setFollowAgentState(readBrowserFollowAgent());
    };
    window.addEventListener(BROWSER_FOLLOW_AGENT_EVENT, onChanged);
    return () => {
      window.removeEventListener(BROWSER_FOLLOW_AGENT_EVENT, onChanged);
    };
  }, []);
  const setFollowAgent = useCallback((enabled: boolean) => {
    writeBrowserFollowAgent(enabled);
    setFollowAgentState(enabled);
  }, []);
  return { followAgent, setFollowAgent };
}
