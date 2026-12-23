import {
  BrowserNewTabPage,
  type BrowserNewTabPageProps,
  type BrowserStartPageQuickLink,
} from "./new-tab/BrowserNewTabPage";

export type { BrowserStartPageQuickLink };
export type BrowserStartPageProps = BrowserNewTabPageProps;

/**
 * Backwards-compatible entry delegating to the context-aware new tab page.
 */
export function BrowserStartPage(props: BrowserStartPageProps) {
  return <BrowserNewTabPage {...props} />;
}
