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
// ASCII brackets stay in the token and are trimmed later when unmatched.
const PATH_TOKEN =
  /(?:~\/|\/(?!\/))[^\s"'`“”‘’「」『』《》〈〉【】，。！？；（）：、]+/g;
const QUOTED_PATH =
  /"((?:~\/|\/(?!\/))[^"\n]+)"|'((?:~\/|\/(?!\/))[^'\n]+)'|`((?:~\/|\/(?!\/))[^`\n]+)`|“((?:~\/|\/(?!\/))[^”\n]+)”|‘((?:~\/|\/(?!\/))[^’\n]+)’|「((?:~\/|\/(?!\/))[^」\n]+)」|『((?:~\/|\/(?!\/))[^』\n]+)』|《((?:~\/|\/(?!\/))[^》\n]+)》|〈((?:~\/|\/(?!\/))[^〉\n]+)〉|【((?:~\/|\/(?!\/))[^】\n]+)】/g;
// Sentence punctuation that never belongs to a path; dots are handled separately so a
// trailing `/..` or `/.` segment survives trimming while `/a.md.` still loses its period.
const TRAILING_PUNCTUATION = /[,;:!?，。；：！？、“”‘’「」『』《》〈〉【】]+$/u;
const TRAILING_DOTS = /\.+$/u;
const TRAILING_DOT_SEGMENT = /\/\.\.?$/u;
const CHINESE_CONTINUATION_STOP = /[，。！？；：、“”‘’「」『』《》〈〉【】]/u;
// Characters that end an exact known-path match instead of continuing its token.
const KNOWN_PATH_TERMINATORS = new Set([
  '"',
  "'",
  "`",
  ",",
  ":",
  ";",
  "!",
  "?",
  "，",
  "。",
  "！",
  "？",
  "；",
  "：",
  "、",
  "）",
  "“",
  "”",
  "‘",
  "’",
  "「",
  "」",
  "『",
  "』",
  "《",
  "》",
  "〈",
  "〉",
  "【",
  "】",
  ")",
  "]",
  "}",
]);
const URL_LIKE_CHUNK = /^(?:[A-Za-z][A-Za-z0-9+.-]*:\/\/|\/\/)/u;
const PARENTHETICAL_SEGMENT = /^(?:\(\d+\)|\[\d+\])/u;
const PROSE_DOTTED_CHUNK = /^(?:[A-Za-z]\.)+[A-Za-z]\.?$/u;
const FILE_EXTENSION = /\.[^./]+$/u;
const MATCHING_OPENING_BRACKET: Record<string, string> = {
  ")": "(",
  "]": "[",
  "}": "{",
};
const MATCHING_CLOSING_BRACKET: Record<string, string> = {
  "(": ")",
  "[": "]",
  "{": "}",
};
// Composer extension tokens (`/skill`, `/skill:name`, `/command`, `/command:name`) are invocations, not paths.
const EXTENSION_TOKEN = /^\/(?:skill|command)(?::|$)/;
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

function isExtensionToken(token: string): boolean {
  return EXTENSION_TOKEN.test(token);
}

function hasPathBoundaryBefore(text: string, index: number): boolean {
  if (index === 0) {
    return true;
  }
  const before = text[index - 1] ?? "";
  // A URL such as `https://host/foo` contains a `/` followed by a host name; skip tokens that
  // sit inside a URL scheme or directly after a word character.
  return (
    before !== ":" &&
    before !== "/" &&
    before !== "." &&
    before !== ")" &&
    before !== "]" &&
    before !== "}" &&
    before !== "）" &&
    !/[A-Za-z0-9]/u.test(before)
  );
}

function stripTrailingPunctuation(value: string): string {
  const withoutPunctuation = value.replace(TRAILING_PUNCTUATION, "");
  if (TRAILING_DOT_SEGMENT.test(withoutPunctuation)) {
    return withoutPunctuation;
  }
  return withoutPunctuation.replace(TRAILING_DOTS, "");
}

function trimToken(raw: string): string {
  let value = raw;
  let changed = true;
  while (changed && value !== "") {
    changed = false;
    const withoutPunctuation = stripTrailingPunctuation(value);
    if (withoutPunctuation !== value) {
      value = withoutPunctuation;
      changed = true;
    }
    const last = value.at(-1) ?? "";
    const opener = MATCHING_OPENING_BRACKET[last];
    if (opener !== undefined) {
      let opens = 0;
      let closes = 0;
      for (const char of value) {
        if (char === opener) opens += 1;
        if (char === last) closes += 1;
      }
      if (closes > opens) {
        value = value.slice(0, -1);
        changed = true;
      }
    }
    // Cut at the first unmatched closing bracket or the opening bracket that
    // leaves a bracket stack open at the end, so `/tmp/foo(see` and
    // `/tmp/foo)text` become `/tmp/foo` while balanced `(1)` names survive.
    const stack: Array<{ close: string; index: number }> = [];
    let cut = -1;
    for (let index = 0; index < value.length; index += 1) {
      const char = value[index] ?? "";
      const expectedClose = MATCHING_CLOSING_BRACKET[char];
      if (expectedClose !== undefined) {
        stack.push({ close: expectedClose, index });
        continue;
      }
      if (MATCHING_OPENING_BRACKET[char] !== undefined) {
        const top = stack.at(-1);
        if (top === undefined || top.close !== char) {
          cut = index;
          break;
        }
        stack.pop();
      }
    }
    if (cut === -1 && stack.length > 0) {
      cut = stack[0]?.index ?? -1;
    }
    if (cut >= 0) {
      value = value.slice(0, cut);
      changed = true;
    }
  }
  return value;
}

type PathCandidate = {
  start: number;
  end: number;
  value: string;
  priority: number;
};

function knownPathForms(knownPaths: readonly string[]): string[] {
  const forms = new Set<string>();
  for (const knownPath of knownPaths) {
    const trimmed = knownPath.trim();
    if (trimmed === "") {
      continue;
    }
    for (const candidate of [trimmed, shortenHome(trimmed)]) {
      const form = candidate.replace(/\/+$/, "");
      if (form !== "" && form !== "/" && form !== "~") {
        forms.add(form);
      }
    }
  }
  return [...forms].sort((left, right) => right.length - left.length);
}

type ContinuationChunkClass = "stop" | "path" | "plain";

/**
 * Classifies one whitespace-separated chunk after a known path: URLs, prose
 * abbreviations and non-numeric bracket annotations stop the continuation;
 * a chunk with a path separator or numeric parenthetical/bracket is a path
 * segment; everything else is a plain word.
 */
function classifyContinuationChunk(chunk: string): ContinuationChunkClass {
  if (URL_LIKE_CHUNK.test(chunk) || chunk.includes("://")) {
    return "stop";
  }
  if (PARENTHETICAL_SEGMENT.test(chunk)) {
    return "path";
  }
  if (/^[（【]/u.test(chunk)) {
    return /^[（【][^）】]*[）】]\//u.test(chunk) ? "path" : "stop";
  }
  if (chunk.includes("/")) {
    return "path";
  }
  if (/^[([{]/u.test(chunk) || PROSE_DOTTED_CHUNK.test(chunk)) {
    return "stop";
  }
  return "plain";
}

function hasFileExtension(chunk: string): boolean {
  return FILE_EXTENSION.test(chunk);
}

function isContinuationBracketSegment(chunk: string): boolean {
  if (chunk.includes("://")) {
    return false;
  }
  return (
    PARENTHETICAL_SEGMENT.test(chunk) ||
    /^[([{（【][^)\]}）】]*[)\]}）】]\//u.test(chunk)
  );
}

function startsAbsolutePath(value: string): boolean {
  return value.startsWith("/") || value.startsWith("~/");
}

/**
 * Reads a continuation directly attached to a known path, or one separated by
 * spaces when the next chunk still looks like a path segment (`/sub folder/spec.md`,
 * `/My Docs (2026)/spec.md`). A trailing plain word is kept only while no earlier
 * continuation chunk already had an extension or was itself a plain word, so
 * `/sub folder` stays whole while `/file.txt now` drops the prose.
 */
function scanKnownContinuation(
  text: string,
  start: number,
): { value: string; end: number } | null {
  const separated = start < text.length && /\s/u.test(text[start] ?? "");
  const expectedClosers: string[] = [];
  let cursor = start;
  while (cursor < text.length) {
    const char = text[cursor] ?? "";
    if (
      char === "\n" ||
      char === "\r" ||
      char === '"' ||
      char === "'" ||
      char === "`" ||
      CHINESE_CONTINUATION_STOP.test(char)
    ) {
      break;
    }
    if (char === "(" || char === "[" || char === "{" || char === "（") {
      expectedClosers.push(
        char === "(" ? ")" : char === "[" ? "]" : char === "{" ? "}" : "）",
      );
      cursor += 1;
      continue;
    }
    if (char === ")" || char === "]" || char === "}" || char === "）") {
      if (expectedClosers.at(-1) === char) {
        expectedClosers.pop();
        cursor += 1;
        continue;
      }
      break;
    }
    cursor += 1;
  }
  const run = text.slice(start, cursor);
  let value = "";
  let valueEnd = start;
  let previousRawEnd = start;
  let keptPlainWord = false;
  let keptFileExtension = false;
  for (const match of run.matchAll(/\S+/g)) {
    const chunkStart = start + (match.index ?? 0);
    const raw = match[0];
    const trimmed = trimToken(raw);
    if (value === "") {
      if (trimmed === "") {
        return null;
      }
      if (trimmed.includes("://")) {
        return null;
      }
      if (separated) {
        if (startsAbsolutePath(trimmed)) {
          return null;
        }
        if (!PARENTHETICAL_SEGMENT.test(trimmed)) {
          return null;
        }
      } else if (
        /^[([{（【“「『《〈]/u.test(trimmed) &&
        !isContinuationBracketSegment(trimmed)
      ) {
        return null;
      }
      value = text.slice(start, chunkStart) + trimmed;
      valueEnd = chunkStart + trimmed.length;
      previousRawEnd = chunkStart + raw.length;
      if (TRAILING_DOT_SEGMENT.test(trimmed)) {
        break;
      }
      if (trimmed !== raw) {
        break;
      }
      if (hasFileExtension(trimmed)) {
        keptFileExtension = true;
      } else if (classifyContinuationChunk(trimmed) === "plain") {
        keptPlainWord = true;
      }
      continue;
    }
    if (trimmed === "") {
      break;
    }
    if (chunkStart > previousRawEnd && startsAbsolutePath(trimmed)) {
      break;
    }
    const chunkClass = classifyContinuationChunk(trimmed);
    if (chunkClass === "stop") {
      break;
    }
    if (chunkClass === "plain") {
      if (keptPlainWord || keptFileExtension) {
        break;
      }
      keptPlainWord = true;
    } else if (hasFileExtension(trimmed)) {
      keptFileExtension = true;
    }
    value += text.slice(previousRawEnd, chunkStart) + trimmed;
    valueEnd = chunkStart + trimmed.length;
    previousRawEnd = chunkStart + raw.length;
    if (TRAILING_DOT_SEGMENT.test(trimmed)) {
      break;
    }
    if (trimmed !== raw) {
      break;
    }
  }
  return value === "" ? null : { value, end: valueEnd };
}

/** The known form plus whatever continuation occupies its token. */
function knownPathExtent(
  text: string,
  index: number,
  form: string,
): { value: string; end: number } {
  const formEnd = index + form.length;
  const next = text[formEnd] ?? "";
  if (formEnd >= text.length || KNOWN_PATH_TERMINATORS.has(next)) {
    return { value: form, end: formEnd };
  }
  if (next !== "/" && !/\s/u.test(next) && !/^[([{（【“「『《〈]/u.test(next)) {
    return { value: form, end: formEnd };
  }
  const tail = scanKnownContinuation(text, formEnd);
  if (tail === null) {
    return { value: form, end: formEnd };
  }
  return { value: form + tail.value, end: tail.end };
}

type SuppressedSpan = { start: number; end: number };

function findKnownMatches(
  text: string,
  knownPaths: readonly string[],
): { candidates: PathCandidate[]; suppressed: SuppressedSpan[] } {
  const candidates: PathCandidate[] = [];
  const suppressed: SuppressedSpan[] = [];
  for (const form of knownPathForms(knownPaths)) {
    let from = 0;
    while (from <= text.length - form.length) {
      const index = text.indexOf(form, from);
      if (index === -1) {
        break;
      }
      from = index + 1;
      const extent = knownPathExtent(text, index, form);
      if (!hasPathBoundaryBefore(text, index)) {
        // A URL or word-adjacent occurrence is not a path, but its whole extent must
        // stay suppressed so the generic scan cannot pick up leftovers like `/file.txt`.
        suppressed.push({ start: index, end: extent.end });
        continue;
      }
      if (isExtensionToken(extent.value)) {
        continue;
      }
      candidates.push({
        start: index,
        end: extent.end,
        value: extent.value,
        priority: 2,
      });
    }
  }
  return { candidates, suppressed };
}

function findQuotedMatches(text: string): PathCandidate[] {
  const candidates: PathCandidate[] = [];
  for (const match of text.matchAll(QUOTED_PATH)) {
    const start = match.index ?? 0;
    const inner = match.slice(1).find((group) => group !== undefined) ?? "";
    const value = trimToken(inner.trim());
    if (value === "" || isExtensionToken(value)) {
      continue;
    }
    candidates.push({
      start,
      end: start + match[0].length,
      value,
      priority: 2,
    });
  }
  return candidates;
}

function findGenericMatches(text: string): PathCandidate[] {
  const candidates: PathCandidate[] = [];
  for (const match of text.matchAll(PATH_TOKEN)) {
    const start = match.index ?? 0;
    if (!hasPathBoundaryBefore(text, start)) {
      continue;
    }
    const token = trimToken(match[0]);
    if (token === "" || isExtensionToken(token)) {
      continue;
    }
    candidates.push({
      start,
      end: start + match[0].length,
      value: token,
      priority: 1,
    });
  }
  return candidates;
}

/**
 * Absolute and `~/` path tokens of one message, deduplicated in first-seen
 * order, with trailing punctuation removed. Authorized known paths and quoted
 * paths are matched whole so spaces and parentheses do not split them.
 */
export function detectAbsolutePaths(
  text: string,
  knownPaths: readonly string[] = [],
): string[] {
  const known = findKnownMatches(text, knownPaths);
  const candidates = [
    ...findQuotedMatches(text),
    ...known.candidates,
    ...findGenericMatches(text),
  ]
    .filter((candidate) => {
      if (
        known.suppressed.some(
          (span) => candidate.start >= span.start && candidate.start < span.end,
        )
      ) {
        return false;
      }
      if (candidate.priority !== 1) {
        return true;
      }
      return !known.candidates.some((knownCandidate) => {
        const remainder = text.slice(knownCandidate.end);
        return (
          knownCandidate.start === candidate.start &&
          candidate.value.length > knownCandidate.value.length &&
          candidate.value.startsWith(knownCandidate.value) &&
          /^[([{（【]/u.test(remainder) &&
          !PARENTHETICAL_SEGMENT.test(remainder)
        );
      });
    })
    .sort((left, right) => {
      if (left.start !== right.start) {
        return left.start - right.start;
      }
      const length = right.value.length - left.value.length;
      if (length !== 0) {
        return length;
      }
      if (left.priority !== right.priority) {
        return right.priority - left.priority;
      }
      return right.end - left.end;
    });

  const seen = new Set<string>();
  const found: string[] = [];
  let lastEnd = 0;
  for (const candidate of candidates) {
    if (candidate.start < lastEnd) {
      continue;
    }
    lastEnd = Math.max(lastEnd, candidate.end);
    if (seen.has(candidate.value)) {
      continue;
    }
    seen.add(candidate.value);
    found.push(candidate.value);
    if (found.length >= MAX_DETECTED_PATHS) {
      break;
    }
  }
  return found;
}

function normalizeSegments(segments: string[]): string[] {
  const normalized: string[] = [];
  for (const segment of segments) {
    if (segment === "" || segment === ".") {
      continue;
    }
    if (segment === "..") {
      if (normalized.length > 0) {
        normalized.pop();
      }
      continue;
    }
    normalized.push(segment);
  }
  return normalized;
}

/**
 * Lexical normalization: quotes, `$HOME`, `.`/`..` segments and duplicate
 * trailing separators. Never resolves symlinks.
 */
function normalizeToken(raw: string): string {
  let value = raw.trim().replace(/^['"`]|['"`]$/g, "");
  if (value === "$HOME" || value.startsWith("$HOME/")) {
    value = `~${value.slice("$HOME".length)}`;
  }
  if (value === "/") {
    return "/";
  }
  if (value === "~") {
    return "~";
  }
  if (value.startsWith("/")) {
    const segments = normalizeSegments(value.split("/"));
    return `/${segments.join("/")}`;
  }
  if (value.startsWith("~/")) {
    const segments = normalizeSegments(value.slice(2).split("/"));
    return segments.length === 0 ? "~" : `~/${segments.join("/")}`;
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

/** The home directory inferred from the first absolute workspace or grant path. */
function inferCurrentHome(
  workspaceRoot: string | null,
  grants: readonly SessionPathGrant[],
): string | null {
  const candidates: Array<string | null> = [
    workspaceRoot,
    ...grants.map((grant) => grant.canonical_path),
  ];
  for (const candidate of candidates) {
    if (candidate === null) {
      continue;
    }
    const match = HOME_PREFIX.exec(candidate.trim());
    if (match !== null) {
      return match[0];
    }
  }
  return null;
}

/**
 * Absolute comparison form. Only `~` tokens expand, and only against the
 * inferred current home, so different users' `/Users/<name>` or `/home/<name>`
 * prefixes never compare equal.
 */
function coveragePath(
  value: string,
  currentHome: string | null,
): string | null {
  const trimmed = value.replace(/\/+$/, "") || "/";
  if (trimmed === "~") {
    return currentHome;
  }
  if (trimmed.startsWith("~/")) {
    return currentHome === null ? null : `${currentHome}${trimmed.slice(1)}`;
  }
  return trimmed;
}

/** Whether a grant already covers a token, comparing resolved absolute forms. */
function grantCovers(
  canonical: string,
  grant: SessionPathGrant,
  currentHome: string | null,
): boolean {
  const candidate = coveragePath(canonical, currentHome);
  const grantPath = coveragePath(grant.canonical_path, currentHome);
  if (candidate === null || grantPath === null) {
    return false;
  }
  if (candidate === grantPath) {
    return true;
  }
  return grant.is_directory && candidate.startsWith(`${grantPath}/`);
}

/** Whether the session workspace root already covers a token. */
function workspaceCovers(
  canonical: string,
  workspaceRoot: string | null,
  currentHome: string | null,
): boolean {
  if (workspaceRoot === null) {
    return false;
  }
  const root = coveragePath(workspaceRoot, currentHome);
  const candidate = coveragePath(canonical, currentHome);
  if (root === null || candidate === null) {
    return false;
  }
  if (root === "" || root === "/" || root === "~") {
    return false;
  }
  return atOrInside(candidate, root);
}

function alreadyInScopeReason(t?: Translate): string {
  return t
    ? t("Already in the current session scope.")
    : "Already in the current session scope.";
}

const LOCAL_PATH_REASONS = new Set([
  "Host preflight failed",
  "Whole-root or $HOME grants are not allowed; pick a subdirectory.",
  "Other session workspaces are permanently blocked.",
  "Braid host state and databases are permanently blocked.",
  "Credential stores and private keys are permanently blocked.",
  "Already in the current session scope.",
]);

const HOST_PATH_REASONS = new Set([
  "path does not exist",
  "path cannot be resolved",
  "another provider's configuration",
  "another session's workspace",
  "another session's runtime directory",
  "braid host state",
  "coarse root",
  "credential store",
  "ssh directory",
  "ssh credential",
  "ssh socket",
  "git hooks",
  "user-configured hard deny",
]);

/**
 * Whether a reason is a local catalog source key that must be re-translated
 * live, rather than an opaque host reason that stays verbatim.
 */
export function isLocalPathReason(reason: string | null): boolean {
  return reason !== null && LOCAL_PATH_REASONS.has(reason);
}

/**
 * Whether a reason is either a local source key or a host reason that has a
 * catalog translation, so a modal can translate it live while keeping opaque
 * host reasons (such as `Blocked by host policy`) verbatim.
 */
export function isTranslatablePathReason(reason: string | null): boolean {
  return (
    isLocalPathReason(reason) ||
    (reason !== null && HOST_PATH_REASONS.has(reason))
  );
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
  const currentHome = inferCurrentHome(workspaceRoot, grants);
  if (workspaceCovers(canonical, workspaceRoot, currentHome)) {
    return {
      canonical,
      verdict: "already",
      reason: alreadyInScopeReason(t),
    };
  }
  if (grants.some((grant) => grantCovers(canonical, grant, currentHome))) {
    return {
      canonical,
      verdict: "already",
      reason: alreadyInScopeReason(t),
    };
  }
  return { canonical, verdict: "grantable", reason: null };
}

/**
 * Reconciles a host preflight answer with the draft composer's own local scope
 * (draft grants and workspace root) when the host answered without that draft
 * scope. A host `blocked` answer always wins.
 */
export function reconcilePreflightWithScope(
  result: PathPreflightResult,
  raw: string,
  grants: SessionPathGrant[],
  workspaceRoot: string | null,
  t?: Translate,
): PathPreflightResult {
  const hostVerdict = verdictFromPreflight(result, raw);
  const candidate = result.canonical_path ?? raw;
  const local = localPathVerdict(candidate, grants, workspaceRoot, t);
  if (hostVerdict.verdict === "blocked") {
    // Host-level draft preflight has no draft workspace or grants and reports a
    // nonexistent path as blocked; a path the draft scope already covers is allowed.
    if (
      result.reason === "path does not exist" &&
      local.verdict === "already"
    ) {
      return {
        ...result,
        allowed: true,
        rule: "already_covered",
        canonical_path: result.canonical_path ?? local.canonical,
        reason: null,
      };
    }
    return result;
  }
  if (hostVerdict.verdict === "grantable") {
    if (local.verdict === "already") {
      return {
        ...result,
        rule: "already_covered",
        canonical_path: result.canonical_path ?? local.canonical,
      };
    }
    if (local.verdict === "blocked") {
      return {
        ...result,
        rule: "blocked",
        allowed: false,
        canonical_path: result.canonical_path ?? local.canonical,
        reason: local.reason,
      };
    }
  }
  return result;
}
