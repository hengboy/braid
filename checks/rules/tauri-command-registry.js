/**
 * Native IPC contract rule.
 *
 * Collects `#[tauri::command]` functions, `tauri::generate_handler![...]`
 * entries and literal `invoke` call sites, then reports a call whose name has
 * no command, a command missing from the handler and a handler entry with no
 * command. Dynamic invocation names are reported as blind spots rather than
 * findings because their target cannot be resolved statically.
 */

import fs from "node:fs";
import path from "node:path";

const COMMAND_ATTRIBUTE =
  /#\[tauri::command[^\]]*\](?:(?:\s|\/\/[^\n]*|#\[[^\]]*\])*)(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)/g;
const HANDLER_MACRO = /tauri\s*::\s*generate_handler\s*!\s*\[/g;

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

/** List regular files below `directory`, sorted by name; a missing root is empty. */
function listFiles(directory, extension, missingIsEmpty) {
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
      files.push(...listFiles(target, extension, false));
    } else if (entry.isFile() && entry.name.endsWith(extension)) {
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

function skipWhitespace(text, start) {
  let index = start;
  while (index < text.length && /\s/.test(text[index])) index += 1;
  return index;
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
 * first argument is a plain string literal and `{ dynamic: true }` otherwise.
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
  if (quote !== '"' && quote !== "'") return { dynamic: true };
  let name = "";
  index += 1;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") return { dynamic: true };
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
    const text = readText(file);
    const lineOf = lineIndex(text);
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
  const text = readText(file);
  const lineOf = lineIndex(text);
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

function collectInvokeSites(root) {
  const sourceDirectory = path.join(root, "src");
  const files = [
    ...listFiles(sourceDirectory, ".ts", true),
    ...listFiles(sourceDirectory, ".tsx", true),
  ].sort();
  const sites = [];
  const blindSpots = [];
  for (const file of files) {
    const text = readText(file);
    const lineOf = lineIndex(text);
    const relative = toPosix(path.relative(root, file));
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
      if (character === '"' || character === "'" || character === "`") {
        index = skipString(text, index);
        continue;
      }
      if (
        isIdentifierStart(character) &&
        !isIdentifierPart(text[index - 1] ?? "")
      ) {
        let end = index + 1;
        while (end < text.length && isIdentifierPart(text[end])) end += 1;
        const word = text.slice(index, end);
        if (word === "invoke" && text[index - 1] !== ".") {
          const call = classifyInvokeCall(text, end);
          if (call !== null) {
            const line = lineOf(index);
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
  const scoped =
    scope === null ? findings : findings.filter((item) => scope.has(item.path));

  return {
    ok: scoped.length === 0,
    findings: scoped.sort(compareFindings),
    blindSpots: blindSpots.sort(compareFindings),
  };
}
