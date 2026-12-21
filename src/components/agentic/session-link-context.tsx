import { createContext, useContext } from "react";

/**
 * Opens an `http(s)` link from session output inside the app. Returns `true`
 * when the link was handled, so the anchor suppresses its own navigation.
 */
export type SessionLinkOpener = (url: string) => boolean;

const SessionLinkContext = createContext<SessionLinkOpener | null>(null);

/** Makes one opener available to session Markdown and tool evidence links. */
export const SessionLinkProvider = SessionLinkContext.Provider;

/** The nearest session link opener, or `null` outside a provider. */
export function useSessionLinkOpener(): SessionLinkOpener | null {
  return useContext(SessionLinkContext);
}
