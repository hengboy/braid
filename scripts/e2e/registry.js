// The one ordered registry of fixed suites. Adding a suite means adding one
// import here and one mapping in coverage-manifest.json.

import s01 from "./suites/s01-bootstrap-auth.js";
import s02 from "./suites/s02-projects-e2e-repo.js";
import s03 from "./suites/s03-composer-session.js";
import s04 from "./suites/s04-timeline-markdown-stream.js";
import s05 from "./suites/s05-queue-steering.js";
import s06 from "./suites/s06-hitl-approvals-errors.js";
import s07 from "./suites/s07-session-detail-context-subagent.js";
import s08 from "./suites/s08-workbench-diff-files.js";
import s09 from "./suites/s09-git-checkpoints-worktree-guards.js";
import s10 from "./suites/s10-thread-lifecycle-search-archive.js";
import s11 from "./suites/s11-palette-shortcuts-settings.js";
import s12 from "./suites/s12-tools-usage-forge.js";
import s13 from "./suites/s13-mobile-and-multi-host.js";
import s14 from "./suites/s14-browser-workbench.js";
import s15 from "./suites/s15-agent-setup-onboarding.js";
import s16 from "./suites/s16-agent-team-v5.js";

export const suites = [
  s01,
  s02,
  s03,
  s04,
  s05,
  s06,
  s07,
  s08,
  s09,
  s10,
  s11,
  s12,
  s13,
  s14,
  s15,
  s16,
];

/** Returns the suites named by `ids`, preserving registry order. */
export function selectSuites(ids) {
  if (!ids || ids.length === 0) return suites;
  const wanted = new Set(ids.map((id) => id.toUpperCase()));
  return suites.filter((suite) => wanted.has(suite.id));
}
