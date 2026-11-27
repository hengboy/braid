/**
 * Native IPC contract rule.
 *
 * Collects `#[tauri::command]` functions, `tauri::generate_handler![...]`
 * entries and literal `invoke` call sites, then reports a call whose name has
 * no command, a command missing from the handler and a handler entry with no
 * command. Dynamic invocation names and alias bindings are reported as blind
 * spots rather than findings because their target cannot be resolved statically.
 */

import fs from "node:fs";
import path from "node:path";

const COMMAND_ATTRIBUTE =
  /#\[tauri::command[^\]]*\](?:(?:\s|#\[[^\]]*\])*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)/g;
const HANDLER_MACRO = /tauri\s*::\s*generate_handler\s*!\s*\[/g;
const FRONTEND_EXTENSIONS = [".ts", ".tsx", ".js", ".jsx"];

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

function toPosix(relative) {
  return relative.split(path.sep).join("/");
}

function isIdentifierPart(character) {
  return /[A-Za-z0-9_$]/.test(character);
}

function isIdentifierStart(character) {
  return /[A-Za-z_$]/.test(character);
}

function isRustIdentifierPart(character) {
  return /[A-Za-z0-9_]/.test(character);
}

/** List regular files below `directory`, sorted by name; a missing root is empty. */
function listFiles(directory, extensions, missingIsEmpty) {
  const suffixes = Array.isArray(extensions) ? extensions : [extensions];
  let entries;
  try {
    entries = fs.readdirSync(directory, { withFileTypes: true });
  } catch (error) {
    if (missingIsEmpty && error?.code === "ENOENT") return [];
    throw new Error(`cannot read directory ${directory}: ${messageOf(error)}`);
  }
  const files = [];
  for (const entry of entries.sort((left, right) =>
    left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
  )) {
    const target = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      files.push(...listFiles(target, suffixes, false));
    } else if (
      entry.isFile() &&
      suffixes.some((suffix) => entry.name.endsWith(suffix))
    ) {
      files.push(target);
    }
  }
  return files;
}

function readText(file) {
  try {
    return fs.readFileSync(file, "utf8");
  } catch (error) {
    throw new Error(`cannot read ${file}: ${messageOf(error)}`);
  }
}

function lineIndex(text) {
  const starts = [0];
  for (let index = 0; index < text.length; index += 1) {
    if (text[index] === "\n") starts.push(index + 1);
  }
  return (offset) => {
    let low = 0;
    let high = starts.length - 1;
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      if (starts[middle] <= offset) low = middle;
      else high = middle - 1;
    }
    return low + 1;
  };
}

/**
 * Match a Rust raw string starting at `start` (`r"..."`, `r#"..."#`,
 * `br#"..."#`, `cr#"..."#`) and return the index after its closing delimiter,
 * or `-1` when `start` does not begin a raw string.
 */
function matchRustRawString(text, start) {
  if (start > 0 && isRustIdentifierPart(text[start - 1])) return -1;
  let index = start;
  if (text[index] === "b" || text[index] === "c") {
    if (text[index + 1] !== "r") return -1;
    index += 2;
  } else if (text[index] === "r") {
    index += 1;
  } else {
    return -1;
  }
  let hashes = 0;
  while (text[index] === "#") {
    hashes += 1;
    index += 1;
  }
  if (text[index] !== '"') return -1;
  index += 1;
  const terminator = `"${"#".repeat(hashes)}`;
  const close = text.indexOf(terminator, index);
  return close === -1 ? text.length : close + terminator.length;
}

/**
 * Match a Rust char literal starting at `start` without consuming lifetimes
 * like `'a` or `'static`. Returns the index after the closing quote or `-1`.
 */
function matchRustCharLiteral(text, start) {
  if (text[start] !== "'") return -1;
  const next = text[start + 1];
  if (next === undefined || next === "\n") return -1;
  if (next === "\\") {
    let index = start + 2;
    if (index >= text.length || text[index] === "\n") return -1;
    index += 1;
    while (index < text.length && text[index] !== "\n") {
      if (text[index] === "'") return index + 1;
      index += 1;
    }
    return -1;
  }
  if (next !== "'" && text[start + 2] === "'") {
    return start + 3;
  }
  return -1;
}

/**
 * Replace Rust `//` line comments and nested block comments with spaces while
 * preserving newlines and string/char literals so character offsets and line
 * numbers stay identical to the original source.
 */
function stripRustComments(text) {
  const out = [];
  let index = 0;
  while (index < text.length) {
    const character = text[index];
    if (character === "r" || character === "b" || character === "c") {
      const rawEnd = matchRustRawString(text, index);
      if (rawEnd !== -1) {
        out.push(text.slice(index, rawEnd));
        index = rawEnd;
        continue;
      }
    }
    if (character === '"') {
      const stringEnd = skipString(text, index);
      out.push(text.slice(index, stringEnd));
      index = stringEnd;
      continue;
    }
    if (character === "'") {
      const charEnd = matchRustCharLiteral(text, index);
      if (charEnd !== -1) {
        out.push(text.slice(index, charEnd));
        index = charEnd;
        continue;
      }
    }
    if (character === "/" && text[index + 1] === "/") {
      const lineEnd = text.indexOf("\n", index);
      const stop = lineEnd === -1 ? text.length : lineEnd;
      out.push(" ".repeat(stop - index));
      index = stop;
      continue;
    }
    if (character === "/" && text[index + 1] === "*") {
      let depth = 1;
      out.push("  ");
      index += 2;
      while (index < text.length && depth > 0) {
        if (text[index] === "/" && text[index + 1] === "*") {
          depth += 1;
          out.push("  ");
          index += 2;
        } else if (text[index] === "*" && text[index + 1] === "/") {
          depth -= 1;
          out.push("  ");
          index += 2;
        } else if (text[index] === "\n") {
          out.push("\n");
          index += 1;
        } else {
          out.push(" ");
          index += 1;
        }
      }
      continue;
    }
    out.push(character);
    index += 1;
  }
  return out.join("");
}

/** Skip a quoted string starting at `start`; returns the index after its terminator. */
function skipString(text, start) {
  const quote = text[start];
  let index = start + 1;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") {
      index += 2;
      continue;
    }
    if (character === quote) return index + 1;
    index += 1;
  }
  return text.length;
}

/**
 * Scan the literal portion of a template string starting at `start` (right
 * after an opening backtick or an interpolation closing brace).
 */
function scanTemplateSegment(text, start) {
  let index = start;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") {
      index += 2;
      continue;
    }
    if (character === "`") return { index: index + 1, ended: true };
    if (character === "$" && text[index + 1] === "{") {
      return { index: index + 2, ended: false };
    }
    index += 1;
  }
  return { index: text.length, ended: true };
}

function skipWhitespace(text, start) {
  let index = start;
  while (index < text.length && /\s/.test(text[index])) index += 1;
  return index;
}

function previousNonWhitespace(text, before) {
  let index = before - 1;
  while (index >= 0 && /\s/.test(text[index])) index -= 1;
  return index;
}

function readIdentifierEndingAt(text, endInclusive) {
  if (endInclusive < 0 || !isIdentifierPart(text[endInclusive])) {
    return null;
  }
  let start = endInclusive;
  while (start > 0 && isIdentifierPart(text[start - 1])) start -= 1;
  return { name: text.slice(start, endInclusive + 1), start };
}

/**
 * Walk backwards across a simple member-access chain (e.g.
 * `window.__TAURI_INTERNALS__`) ending at `endInclusive` and return its start
 * offset.
 */
function memberChainStart(text, endInclusive) {
  let cursor = endInclusive;
  while (cursor >= 0) {
    const ident = readIdentifierEndingAt(text, cursor);
    if (ident === null) break;
    const prev = previousNonWhitespace(text, ident.start);
    if (prev >= 0 && text[prev] === ".") {
      let beforeDot = prev - 1;
      if (beforeDot >= 0 && text[beforeDot] === "?") beforeDot -= 1;
      const prevOwner = previousNonWhitespace(text, beforeDot + 1);
      if (prevOwner >= 0 && isIdentifierPart(text[prevOwner])) {
        cursor = prevOwner;
        continue;
      }
    }
    return ident.start;
  }
  return endInclusive;
}

function isAssignmentRightHandSide(text, exprStart) {
  const prev = previousNonWhitespace(text, exprStart);
  if (prev < 0 || text[prev] !== "=") return false;
  const beforeEq = prev > 0 ? text[prev - 1] : "";
  const afterEq = text[prev + 1] ?? "";
  if (
    beforeEq === "=" ||
    beforeEq === "!" ||
    beforeEq === "<" ||
    beforeEq === ">" ||
    afterEq === "=" ||
    afterEq === ">"
  ) {
    return false;
  }
  return true;
}

function hasAsAlias(text, afterWord) {
  const keywordStart = skipWhitespace(text, afterWord);
  if (
    text.slice(keywordStart, keywordStart + 2) !== "as" ||
    isIdentifierPart(text[keywordStart + 2] ?? "")
  ) {
    return false;
  }
  const aliasStart = skipWhitespace(text, keywordStart + 2);
  return aliasStart < text.length && isIdentifierStart(text[aliasStart]);
}

/**
 * Read the type-argument list of a turbofish when one follows `start`.
 * Returns the index after `>` or `null` when no plausible type arguments exist.
 */
function skipTypeArguments(text, start) {
  if (text[start] !== "<" || /\s/.test(text[start + 1] ?? " ")) return null;
  let depth = 0;
  let index = start;
  while (index < text.length) {
    const character = text[index];
    if (character === "<") depth += 1;
    else if (character === ">") {
      depth -= 1;
      if (depth === 0) return index + 1;
    } else if (character === ";" || character === "{") {
      return null;
    }
    index += 1;
  }
  return null;
}

/**
 * Classify a call at the identifier ending at `afterWord`.
 *
 * Returns `null` when the identifier is not called, `{ name }` for a call whose
 * first argument is a plain string or interpolation-free template literal, and
 * `{ dynamic: true }` otherwise.
 */
function classifyInvokeCall(text, afterWord) {
  let index = skipWhitespace(text, afterWord);
  if (text[index] === "<") {
    const afterTypes = skipTypeArguments(text, index);
    if (afterTypes === null) return null;
    index = skipWhitespace(text, afterTypes);
  }
  if (text[index] !== "(") return null;
  index = skipWhitespace(text, index + 1);
  const quote = text[index];
  if (quote !== '"' && quote !== "'" && quote !== "`") {
    return { dynamic: true };
  }
  let name = "";
  index += 1;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") return { dynamic: true };
    if (quote === "`" && character === "$" && text[index + 1] === "{") {
      return { dynamic: true };
    }
    if (character === quote) break;
    name += character;
    index += 1;
  }
  if (index >= text.length) return { dynamic: true };
  const afterLiteral = skipWhitespace(text, index + 1);
  if (text[afterLiteral] !== "," && text[afterLiteral] !== ")") {
    return { dynamic: true };
  }
  return { name };
}

function collectCommandFunctions(root) {
  const sourceDirectory = path.join(root, "src-tauri", "src");
  const files = listFiles(sourceDirectory, ".rs", true);
  const commands = [];
  for (const file of files) {
    const rawText = readText(file);
    const text = stripRustComments(rawText);
    const lineOf = lineIndex(rawText);
    const relative = toPosix(path.relative(root, file));
    for (const match of text.matchAll(COMMAND_ATTRIBUTE)) {
      const name = match[1];
      const nameOffset = match.index + match[0].length - name.length;
      commands.push({ name, path: relative, line: lineOf(nameOffset) });
    }
  }
  return commands;
}

function collectHandlerEntries(root) {
  const file = path.join(root, "src-tauri", "src", "lib.rs");
  const rawText = readText(file);
  const text = stripRustComments(rawText);
  const lineOf = lineIndex(rawText);
  const entries = [];
  for (const match of text.matchAll(HANDLER_MACRO)) {
    const open = match.index + match[0].length - 1;
    let depth = 0;
    let close = -1;
    for (let index = open; index < text.length; index += 1) {
      if (text[index] === "[") depth += 1;
      else if (text[index] === "]") {
        depth -= 1;
        if (depth === 0) {
          close = index;
          break;
        }
      }
    }
    if (close === -1) {
      throw new Error(
        `unterminated tauri::generate_handler! at ${file}:${lineOf(open)}`,
      );
    }
    const body = text.slice(open + 1, close);
    let start = 0;
    let nested = 0;
    const pushEntry = (itemStart, itemEnd) => {
      const raw = body.slice(itemStart, itemEnd);
      const leading = raw.length - raw.trimStart().length;
      const item = raw.trim();
      if (item.length === 0) return;
      const entry = item.replace(/::<[^>]*>$/, "");
      const separator = entry.lastIndexOf("::");
      const name = (
        separator === -1 ? entry : entry.slice(separator + 2)
      ).trim();
      if (name.length === 0) return;
      entries.push({
        name,
        path: "src-tauri/src/lib.rs",
        line: lineOf(open + 1 + itemStart + leading),
      });
    };
    for (let index = 0; index < body.length; index += 1) {
      const character = body[index];
      if (
        character === "(" ||
        character === "[" ||
        character === "{" ||
        character === "<"
      ) {
        nested += 1;
      } else if (
        character === ")" ||
        character === "]" ||
        character === "}" ||
        character === ">"
      ) {
        nested = Math.max(0, nested - 1);
      } else if (character === "," && nested === 0) {
        pushEntry(start, index);
        start = index + 1;
      }
    }
    pushEntry(start, body.length);
  }
  return entries;
}

function resolveInvokeTarget(text, index) {
  const prev = previousNonWhitespace(text, index);
  if (prev < 0 || text[prev] !== ".") {
    const prevIdent = readIdentifierEndingAt(text, prev);
    if (prevIdent !== null && prevIdent.name === "function") return null;
    return { exprStart: index, isMember: false };
  }
  let beforeDot = prev - 1;
  if (beforeDot >= 0 && text[beforeDot] === "?") beforeDot -= 1;
  const ownerEnd = previousNonWhitespace(text, beforeDot + 1);
  const owner = readIdentifierEndingAt(text, ownerEnd);
  if (owner === null || owner.name !== "__TAURI_INTERNALS__") return null;
  return { exprStart: memberChainStart(text, ownerEnd), isMember: true };
}

function collectInvokeSites(root) {
  const sourceDirectory = path.join(root, "src");
  const files = listFiles(sourceDirectory, FRONTEND_EXTENSIONS, true).sort();
  const sites = [];
  const blindSpots = [];
  for (const file of files) {
    const text = readText(file);
    const lineOf = lineIndex(text);
    const relative = toPosix(path.relative(root, file));
    const templateBraceDepths = [];
    let index = 0;
    while (index < text.length) {
      const character = text[index];
      if (character === "/" && text[index + 1] === "/") {
        const end = text.indexOf("\n", index);
        index = end === -1 ? text.length : end;
        continue;
      }
      if (character === "/" && text[index + 1] === "*") {
        const end = text.indexOf("*/", index + 2);
        index = end === -1 ? text.length : end + 2;
        continue;
      }
      if (character === '"' || character === "'") {
        index = skipString(text, index);
        continue;
      }
      if (character === "`") {
        const segment = scanTemplateSegment(text, index + 1);
        if (!segment.ended) templateBraceDepths.push(0);
        index = segment.index;
        continue;
      }
      if (character === "{" && templateBraceDepths.length > 0) {
        templateBraceDepths[templateBraceDepths.length - 1] += 1;
        index += 1;
        continue;
      }
      if (character === "}" && templateBraceDepths.length > 0) {
        const depth = templateBraceDepths[templateBraceDepths.length - 1];
        if (depth > 0) {
          templateBraceDepths[templateBraceDepths.length - 1] = depth - 1;
          index += 1;
        } else {
          templateBraceDepths.pop();
          const segment = scanTemplateSegment(text, index + 1);
          if (!segment.ended) templateBraceDepths.push(0);
          index = segment.index;
        }
        continue;
      }
      if (
        isIdentifierStart(character) &&
        !isIdentifierPart(text[index - 1] ?? "")
      ) {
        let end = index + 1;
        while (end < text.length && isIdentifierPart(text[end])) end += 1;
        const word = text.slice(index, end);
        if (word === "invoke") {
          const target = resolveInvokeTarget(text, index);
          if (target !== null) {
            const call = classifyInvokeCall(text, end);
            const line = lineOf(index);
            if (call !== null) {
              if (typeof call.name === "string") {
                sites.push({ name: call.name, path: relative, line });
              } else {
                blindSpots.push({
                  path: relative,
                  line,
                  message:
                    "invoke call has a command name that cannot be proven to be a string literal",
                });
              }
            } else if (
              isAssignmentRightHandSide(text, target.exprStart) ||
              (!target.isMember && hasAsAlias(text, end))
            ) {
              blindSpots.push({
                path: relative,
                line,
                message:
                  "invoke alias binding prevents static command resolution",
              });
            }
          }
        }
        index = end;
        continue;
      }
      index += 1;
    }
  }
  return { sites, blindSpots };
}

function compareFindings(left, right) {
  if (left.path !== right.path) return left.path < right.path ? -1 : 1;
  if (left.line !== right.line) return left.line - right.line;
  if (left.code !== right.code) return left.code < right.code ? -1 : 1;
  return 0;
}

export default async function run({ root, changedFiles }) {
  const commands = collectCommandFunctions(root);
  const registrations = collectHandlerEntries(root);
  const { sites, blindSpots } = collectInvokeSites(root);

  const commandNames = new Set(commands.map((command) => command.name));
  const registeredNames = new Set(
    registrations.map((registration) => registration.name),
  );

  const findings = [];
  for (const site of sites) {
    if (!commandNames.has(site.name)) {
      findings.push({
        code: "missing-command",
        path: site.path,
        line: site.line,
        message: `invoke("${site.name}") has no #[tauri::command] function`,
      });
    }
  }
  for (const command of commands) {
    if (!registeredNames.has(command.name)) {
      findings.push({
        code: "unregistered-command",
        path: command.path,
        line: command.line,
        message: `command "${command.name}" is missing from tauri::generate_handler!`,
        commandName: command.name,
      });
    }
  }
  for (const registration of registrations) {
    if (!commandNames.has(registration.name)) {
      findings.push({
        code: "orphan-registration",
        path: registration.path,
        line: registration.line,
        message: `generate_handler! entry "${registration.name}" has no #[tauri::command] function`,
      });
    }
  }

  const scope = Array.isArray(changedFiles) ? new Set(changedFiles) : null;
  let scopedFindings = findings;
  let scopedBlindSpots = blindSpots;
  if (scope !== null) {
    const invokedInScope = new Set(
      sites.filter((site) => scope.has(site.path)).map((site) => site.name),
    );
    scopedFindings = findings.filter(
      (item) =>
        scope.has(item.path) ||
        (item.code === "unregistered-command" &&
          invokedInScope.has(item.commandName)),
    );
    scopedBlindSpots = blindSpots.filter((item) => scope.has(item.path));
  }

  const normalizedFindings = scopedFindings
    .map(({ code, path: filePath, line, message }) => ({
      code,
      path: filePath,
      line,
      message,
    }))
    .sort(compareFindings);

  return {
    ok: normalizedFindings.length === 0,
    findings: normalizedFindings,
    blindSpots: scopedBlindSpots.sort(compareFindings),
  };
}
