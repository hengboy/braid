import { zhAgentSetup } from "./agent-setup";
import { zhComponents } from "./components";
import { zhFoundation } from "./foundation";
import { zhHosts } from "./hosts";
import { zhProjectsTools } from "./projects-tools";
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
  ...zhAgentSetup,
};
