import { zhAgentSetup } from "./agent-setup";
import { zhBrowser } from "./browser";
import { zhComponents } from "./components";
import { zhFoundation } from "./foundation";
import { zhHooksNotifications } from "./hooks-notifications";
import { zhHosts } from "./hosts";
import { zhPlugins } from "./plugins";
import { zhProjectsTools } from "./projects-tools";
import { zhProviderQuota } from "./provider-quota";
import { zhReview } from "./review";
import { zhShell } from "./shell";
import { zhThreadComposer } from "./thread-composer";
import { zhThreadTimeline } from "./thread-timeline";

export const ZH_MESSAGES: Record<string, string> = {
  ...zhFoundation,
  ...zhShell,
  ...zhComponents,
  ...zhHosts,
  ...zhProjectsTools,
  ...zhReview,
  ...zhThreadComposer,
  ...zhThreadTimeline,
  ...zhBrowser,
  ...zhAgentSetup,
  ...zhProviderQuota,
  ...zhHooksNotifications,
  ...zhPlugins,
};
