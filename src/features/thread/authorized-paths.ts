import type {
  PathAccessMode,
  PathGrantScope,
  PathPreflightResult,
  SessionPathGrant,
} from "@braid/protocol-ts";
import type { Translate } from "@/lib/i18n";

/** Quick, non-authoritative classification of one detected path. */
export type PastedPathVerdict = "grantable" | "already" | "blocked";

/** One absolute path token found in composer text, with its local hint. */
export type DetectedPath = {
  raw: string;
  canonical: string;
  verdict: PastedPathVerdict;
  reason: string | null;
};

/** The grant input a confirmed `ok` path becomes on submit. */
export type ConfirmedPathGrantDraft = {
  path: string;
  access_mode: PathAccessMode;
  scope: PathGrantScope;
};

// `~`-relative or absolute tokens; a protocol separator (`//`) is not a path.
const PATH_TOKEN = /(?:~\/|\/(?!\/))[^\s"'`，。！？；（）()]+/g;
const TRAILING_PUNCTUATION = /[,.;:!?，。；：！？]+$/;
// Composer extension tokens (`/skill:name`, `/command:name`) are invocations, not paths.
const EXTENSION_TOKEN = /^\/(?:skill|command):[^\s/]+/;
const HOME_PREFIX = /^(\/Users|\/home)\/[^/]+/;
const MAX_DETECTED_PATHS = 6;

const COARSE_ROOT_DENY = new Set(["/", "/Users", "/home", "/Volumes"]);
const SESSION_WORKTREE_DENY = ["~/.braid/worktrees", "~/.braid/loose"];
const HOST_STATE_DENY = [
  "~/.braid",
  "~/.braid/trusted_actions.json",
  "~/.braid/config.toml",
  "~/.braid/hooks.toml",
];
const CREDENTIAL_DENY = [
  "~/.ssh",
  "~/.aws",
  "~/.gnupg",
  "~/.config/gcloud",
  "~/.azure",
  "~/.kube",
  "~/.netrc",
  "~/.npmrc",
];

/**
 * Replaces a leading `/Users/<name>` or `/home/<name>` with `~` so a grant the
 * host reports as an absolute path stays comparable to a `~`-relative token.
 */
export function shortenHome(path: string): string {
  const trimmed = path.replace(/\/+$/, "");
  const match = HOME_PREFIX.exec(trimmed);
  if (!match) {
    return trimmed;
  }
  const rest = trimmed.slice(match[0].length);
  return rest === "" ? "~" : `~${rest}`;
}

/**
 * Absolute and `~/` path tokens of one message, deduplicated in first-seen
 * order, with trailing punctuation removed.
 */
export function detectAbsolutePaths(text: string): string[] {
  const seen = new Set<string>();
  const found: string[] = [];
  for (const match of text.matchAll(PATH_TOKEN)) {
    const index = match.index ?? 0;
    const before = index > 0 ? text[index - 1] : "";
    // A URL such as `https://host/foo` contains a `/` followed by a host name; skip tokens that
    // sit inside a URL scheme or directly after a word character.
    if (before === ":" || before === "/" || /[A-Za-z0-9]/u.test(before)) {
      continue;
    }
    const token = match[0].replace(TRAILING_PUNCTUATION, "");
    if (token === "" || EXTENSION_TOKEN.test(token) || seen.has(token)) {
      continue;
    }
    seen.add(token);
    found.push(token);
    if (found.length >= MAX_DETECTED_PATHS) {
      break;
    }
  }
  return found;
}

/** Lexical normalization: quotes, `$HOME`, duplicate trailing separators. */
function normalizeToken(raw: string): string {
  let value = raw.trim().replace(/^['"`]|['"`]$/g, "");
  if (value === "$HOME" || value.startsWith("$HOME/")) {
    value = `~${value.slice("$HOME".length)}`;
  }
  if (value === "/") {
    return "/";
  }
  return value.replace(/\/+$/, "");
}

/** The `~`-relative form of a token, or null when it is not home-relative. */
function homeRelative(canonical: string): string | null {
  if (canonical === "~" || canonical.startsWith("~/")) {
    return canonical;
  }
  const shortened = shortenHome(canonical);
  return shortened === "~" || shortened.startsWith("~/") ? shortened : null;
}

/** Whether `path` is `root` itself or sits inside it. */
function atOrInside(path: string, root: string): boolean {
  return path === root || path.startsWith(`${root}/`);
}

/** The local reason a token can never be granted, or null when it may be. */
function hardDenyReason(
  canonical: string,
  workspaceRoot: string | null,
  t?: Translate,
): string | null {
  const say = (source: string): string => (t ? t(source) : source);
  if (COARSE_ROOT_DENY.has(canonical)) {
    return say(
      "Whole-root or $HOME grants are not allowed; pick a subdirectory.",
    );
  }
  const home = homeRelative(canonical);
  if (home === null) {
    return null;
  }
  if (home === "~") {
    return say(
      "Whole-root or $HOME grants are not allowed; pick a subdirectory.",
    );
  }
  const root = workspaceRoot === null ? null : shortenHome(workspaceRoot);
  if (SESSION_WORKTREE_DENY.some((dir) => atOrInside(home, dir))) {
    if (root !== null && atOrInside(home, root)) {
      return null;
    }
    return say("Other session workspaces are permanently blocked.");
  }
  if (atOrInside(home, "~/.braid") || HOST_STATE_DENY.includes(home)) {
    return say("Braid host state and databases are permanently blocked.");
  }
  if (CREDENTIAL_DENY.some((dir) => atOrInside(home, dir))) {
    return say("Credential stores and private keys are permanently blocked.");
  }
  return null;
}

/** Whether a grant already covers a token, comparing `~`-shortened forms. */
function grantCovers(canonical: string, grant: SessionPathGrant): boolean {
  const candidates = new Set([canonical, shortenHome(canonical)]);
  const grantPaths = new Set([
    grant.canonical_path,
    shortenHome(grant.canonical_path),
  ]);
  for (const candidate of candidates) {
    for (const grantPath of grantPaths) {
      if (candidate === grantPath) {
        return true;
      }
      if (grant.is_directory && candidate.startsWith(`${grantPath}/`)) {
        return true;
      }
    }
  }
  return false;
}

/**
 * Maps the host's authoritative preflight answer onto the local verdict shape,
 * so a composer or panel renders the same three tones either way.
 */
export function verdictFromPreflight(
  result: PathPreflightResult,
  raw: string,
): Omit<DetectedPath, "raw"> {
  const canonical = result.canonical_path ?? normalizeToken(raw);
  const rule = result.rule;
  const verdict: PastedPathVerdict =
    rule === "blocked" || rule === "hard_deny" || result.allowed === false
      ? "blocked"
      : rule === "already_covered" ||
          rule === "workspace" ||
          rule === "granted" ||
          rule === "read_only_runtime"
        ? "already"
        : "grantable";
  return { canonical, verdict, reason: result.reason ?? null };
}

/**
 * Instant local hint for one path. The host's `path_preflight_check` stays
 * authoritative; this only keeps the composer responsive before it answers.
 */
export function localPathVerdict(
  raw: string,
  grants: SessionPathGrant[],
  workspaceRoot: string | null,
  t?: Translate,
): Omit<DetectedPath, "raw"> {
  const canonical = normalizeToken(raw);
  const denied = hardDenyReason(canonical, workspaceRoot, t);
  if (denied !== null) {
    return { canonical, verdict: "blocked", reason: denied };
  }
  if (grants.some((grant) => grantCovers(canonical, grant))) {
    return {
      canonical,
      verdict: "already",
      reason: t
        ? t("Already in the current session scope.")
        : "Already in the current session scope.",
    };
  }
  return { canonical, verdict: "grantable", reason: null };
}
