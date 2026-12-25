/**
 * Electron IPC contract rule.
 *
 * Verifies the Electron desktop bridge stays in step across three surfaces:
 * the sandboxed preload channel whitelist, `ipcMain.handle`/`ipcMain.on`
 * registrations in the main process, and the `window.braidDesktop` calls made
 * by `src/platform/electron-adapter.ts` and the preload-only migration
 * bootstrap. It also rejects raw `ipcRenderer` exposure and renderer imports
 * of `electron`. Dynamic channel names and dynamic bridge access are reported
 * as blind spots because their target cannot be proven statically.
 */

import fs from "node:fs";
import path from "node:path";

const CODE_EXTENSIONS = new Set([
  ".ts",
  ".tsx",
  ".cts",
  ".mts",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
]);
const PRELOAD_PATH = "desktop/electron/preload.cts";
const ADAPTER_PATH = "src/platform/electron-adapter.ts";
const BOOTSTRAP_PATH = "public/desktop-migration.js";
const MAIN_DIRECTORY = "desktop/electron";
const SRC_DIRECTORY = "src";

function messageOf(error) {
  return error instanceof Error ? error.message : String(error);
}

function toPosix(relative) {
  return relative.split(path.sep).join("/");
}

function listFiles(directory, root) {
  let entries;
  try {
    entries = fs.readdirSync(path.join(root, directory), {
      withFileTypes: true,
    });
  } catch (error) {
    if (error?.code === "ENOENT") return [];
    throw new Error(`cannot read directory ${directory}: ${messageOf(error)}`);
  }
  const files = [];
  for (const entry of entries.sort((a, b) =>
    a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
  )) {
    const relative = toPosix(path.join(directory, entry.name));
    if (entry.isDirectory()) {
      if (entry.name === "__tests__" || entry.name === "node_modules") continue;
      files.push(...listFiles(relative, root));
    } else if (entry.isFile()) {
      files.push(relative);
    }
  }
  return files;
}

function readText(root, relative) {
  try {
    return fs.readFileSync(path.join(root, relative), "utf8");
  } catch (error) {
    if (error?.code === "ENOENT") return null;
    throw new Error(`cannot read ${relative}: ${messageOf(error)}`);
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

function skipTemplate(text, start) {
  let index = start + 1;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") {
      index += 2;
      continue;
    }
    if (character === "`") return index + 1;
    if (character === "$" && text[index + 1] === "{") {
      index += 2;
      let depth = 1;
      while (index < text.length && depth > 0) {
        const inner = text[index];
        if (inner === '"' || inner === "'") {
          index = skipString(text, index);
          continue;
        }
        if (inner === "`") {
          index = skipTemplate(text, index);
          continue;
        }
        if (inner === "{") depth += 1;
        else if (inner === "}") depth -= 1;
        index += 1;
      }
      continue;
    }
    index += 1;
  }
  return text.length;
}

/** Replace comments with spaces, preserving offsets/newlines and strings. */
function stripComments(text) {
  const out = [];
  let index = 0;
  while (index < text.length) {
    const character = text[index];
    if (character === '"' || character === "'") {
      const end = skipString(text, index);
      out.push(text.slice(index, end));
      index = end;
      continue;
    }
    if (character === "`") {
      const end = skipTemplate(text, index);
      out.push(text.slice(index, end));
      index = end;
      continue;
    }
    if (character === "/" && text[index + 1] === "/") {
      const end = text.indexOf("\n", index);
      const stop = end === -1 ? text.length : end;
      out.push(" ".repeat(stop - index));
      index = stop;
      continue;
    }
    if (character === "/" && text[index + 1] === "*") {
      const end = text.indexOf("*/", index + 2);
      const stop = end === -1 ? text.length : end + 2;
      out.push(text.slice(index, stop).replace(/[^\n]/g, " "));
      index = stop;
      continue;
    }
    out.push(character);
    index += 1;
  }
  return out.join("");
}

function skipWhitespace(text, start) {
  let index = start;
  while (index < text.length && /\s/.test(text[index])) index += 1;
  return index;
}

/** Read the first call argument: literal channel or `{ value, dynamic }`. */
function firstArgument(text, afterOpenParen) {
  let index = skipWhitespace(text, afterOpenParen);
  const quote = text[index];
  if (quote !== '"' && quote !== "'" && quote !== "`") {
    return { dynamic: true, value: null, end: index };
  }
  let value = "";
  index += 1;
  while (index < text.length) {
    const character = text[index];
    if (character === "\\") {
      // Escaped characters are kept literal enough for contract matching.
      value += text[index + 1] ?? "";
      index += 2;
      continue;
    }
    if (quote === "`" && character === "$" && text[index + 1] === "{") {
      return { dynamic: true, value: null, end: index };
    }
    if (character === quote) {
      return { dynamic: false, value, end: index + 1 };
    }
    value += character;
    index += 1;
  }
  return { dynamic: true, value: null, end: text.length };
}

function extractBridgeMethods(source) {
  const match = /\bconst\s+bridge\s*=\s*\{/.exec(source);
  if (!match) return [];
  const open = match.index + match[0].length - 1;
  let depth = 0;
  let close = -1;
  for (let index = open; index < source.length; index += 1) {
    const character = source[index];
    if (character === '"' || character === "'") {
      index = skipString(source, index) - 1;
      continue;
    }
    if (character === "`") {
      index = skipTemplate(source, index) - 1;
      continue;
    }
    if (character === "{") depth += 1;
    else if (character === "}") {
      depth -= 1;
      if (depth === 0) {
        close = index;
        break;
      }
    }
  }
  if (close === -1) return [];
  const bodyStart = open + 1;
  const body = source.slice(bodyStart, close);
  const methods = [];
  let index = 0;
  let nesting = 0;
  while (index < body.length) {
    const character = body[index];
    if (character === '"' || character === "'") {
      index = skipString(body, index);
      continue;
    }
    if (character === "`") {
      index = skipTemplate(body, index);
      continue;
    }
    if (character === "{" || character === "(" || character === "[") {
      nesting += 1;
      index += 1;
      continue;
    }
    if (character === "}" || character === ")" || character === "]") {
      nesting = Math.max(0, nesting - 1);
      index += 1;
      continue;
    }
    if (nesting === 0 && /[A-Za-z_$]/.test(character)) {
      let end = index + 1;
      while (end < body.length && /[\w$]/.test(body[end])) end += 1;
      const name = body.slice(index, end);
      const colon = skipWhitespace(body, end);
      if (body[colon] === ":" || body[colon] === "(") {
        const before = body.slice(0, index).trimEnd();
        if (before.length === 0 || before.endsWith(",")) {
          methods.push(name);
        }
      }
      index = end;
      continue;
    }
    index += 1;
  }
  return methods;
}

export default async function run({ root, changedFiles }) {
  const findings = [];
  const blindSpots = [];
  const mainFiles = listFiles(MAIN_DIRECTORY, root).filter(
    (file) =>
      CODE_EXTENSIONS.has(path.extname(file)) && !file.endsWith(".d.ts"),
  );
  const preloadRaw = readText(root, PRELOAD_PATH);
  if (preloadRaw === null) {
    return { ok: true, findings: [], blindSpots: [] };
  }
  const preload = stripComments(preloadRaw);
  const preloadLine = lineIndex(preloadRaw);

  const preloadRequests = new Set();
  const handlerChannels = new Map();
  const exposedRenderer = [];

  const callPattern =
    /\b(ipcRenderer|ipcMain)\s*\.\s*(invoke|sendSync|send|on|once|handle|handleOnce)\s*\(/g;
  for (const file of mainFiles) {
    const raw = readText(root, file);
    if (raw === null) continue;
    const text = stripComments(raw);
    const lineOf = lineIndex(raw);
    for (const match of text.matchAll(callPattern)) {
      const owner = match[1];
      const method = match[2];
      const open = match.index + match[0].length - 1;
      const arg = firstArgument(text, open + 1);
      const line = lineOf(match.index);
      if (arg.dynamic) {
        if (
          owner === "ipcRenderer" ||
          (owner === "ipcMain" && method.startsWith("handle"))
        ) {
          blindSpots.push({
            path: file,
            line,
            message: `${owner}.${method} channel must be a string literal`,
          });
        }
        continue;
      }
      if (
        owner === "ipcRenderer" &&
        (method === "invoke" || method === "sendSync")
      ) {
        preloadRequests.add(arg.value);
      } else if (
        owner === "ipcMain" &&
        (method === "handle" || method === "handleOnce" || method === "on")
      ) {
        handlerChannels.set(arg.value, { path: file, line });
      }
    }
  }

  const bridgeMethods = extractBridgeMethods(preload);
  const exposePattern = /contextBridge\s*\.\s*exposeInMainWorld\s*\(/g;
  for (const match of preload.matchAll(exposePattern)) {
    const open = match.index + match[0].length - 1;
    const arg = firstArgument(preload, open + 1);
    const line = preloadLine(match.index);
    if (
      !arg.dynamic &&
      (arg.value === "ipcRenderer" || arg.value === "electron")
    ) {
      findings.push({
        code: "exposed-ipc-renderer",
        path: PRELOAD_PATH,
        line,
        message: `contextBridge must not expose "${arg.value}"`,
      });
    }
  }
  if (bridgeMethods.includes("ipcRenderer")) {
    findings.push({
      code: "exposed-ipc-renderer",
      path: PRELOAD_PATH,
      line: 1,
      message: "the braidDesktop bridge must not expose raw ipcRenderer",
    });
  }

  for (const channel of preloadRequests) {
    if (!handlerChannels.has(channel)) {
      findings.push({
        code: "missing-handler",
        path: PRELOAD_PATH,
        line: 1,
        message: `preload invokes "${channel}" but no ipcMain handler registers it`,
        channel,
      });
    }
  }
  for (const [channel, site] of handlerChannels) {
    if (!preloadRequests.has(channel)) {
      findings.push({
        code: "orphan-handler",
        path: site.path,
        line: site.line,
        message: `ipcMain handler "${channel}" is not invoked by the preload whitelist`,
        channel,
      });
    }
  }

  const bridgeCalls = [];
  const adapterRaw = readText(root, ADAPTER_PATH);
  if (adapterRaw !== null) {
    const adapter = stripComments(adapterRaw);
    const lineOf = lineIndex(adapterRaw);
    for (const match of adapter.matchAll(
      /\bbridge\s*\(\s*\)\s*\.\s*([A-Za-z_$][\w$]*)/g,
    )) {
      bridgeCalls.push({
        path: ADAPTER_PATH,
        line: lineOf(match.index),
        name: match[1],
      });
    }
    for (const match of adapter.matchAll(/\bbridge\s*\(\s*\)[^\n;]{0,30}\[/g)) {
      blindSpots.push({
        path: ADAPTER_PATH,
        line: lineOf(match.index),
        message: "dynamic bridge method access cannot be proven statically",
      });
    }
  }
  const bootstrapRaw = readText(root, BOOTSTRAP_PATH);
  if (bootstrapRaw !== null) {
    const bootstrap = stripComments(bootstrapRaw);
    const lineOf = lineIndex(bootstrapRaw);
    for (const match of bootstrap.matchAll(
      /\bbridge\s*\.\s*([A-Za-z_$][\w$]*)/g,
    )) {
      bridgeCalls.push({
        path: BOOTSTRAP_PATH,
        line: lineOf(match.index),
        name: match[1],
      });
    }
  }
  const bridgeNames = new Set(bridgeMethods);
  for (const call of bridgeCalls) {
    if (!bridgeNames.has(call.name)) {
      findings.push({
        code: "missing-bridge-method",
        path: call.path,
        line: call.line,
        message: `bridge method "${call.name}" is not defined by the preload whitelist`,
        methodName: call.name,
      });
    }
  }
  const calledNames = new Set(bridgeCalls.map((call) => call.name));
  for (const method of bridgeMethods) {
    if (!calledNames.has(method) && method !== "ipcRenderer") {
      findings.push({
        code: "unused-bridge-method",
        path: PRELOAD_PATH,
        line: 1,
        message: `preload bridge method "${method}" is never called by the adapter or bootstrap`,
        methodName: method,
      });
    }
  }

  for (const file of listFiles(SRC_DIRECTORY, root)) {
    if (!CODE_EXTENSIONS.has(path.extname(file))) continue;
    const raw = readText(root, file);
    if (raw === null) continue;
    const text = stripComments(raw);
    const match =
      /\b(?:from\s*|require\s*\(\s*|import\s*\(\s*)["']electron["']/.exec(text);
    if (match) {
      findings.push({
        code: "renderer-electron-import",
        path: file,
        line: lineIndex(raw)(match.index),
        message:
          "renderer source must use window.braidDesktop, never import electron",
      });
    }
  }

  const scope = Array.isArray(changedFiles) ? new Set(changedFiles) : null;
  let scopedFindings = findings;
  let scopedBlindSpots = blindSpots;
  if (scope !== null) {
    const preloadChanged = scope.has(PRELOAD_PATH);
    const adapterChanged = scope.has(ADAPTER_PATH) || scope.has(BOOTSTRAP_PATH);
    scopedFindings = findings.filter((item) => {
      if (scope.has(item.path)) return true;
      if (item.code === "missing-handler" && preloadChanged) return true;
      if (item.code === "missing-bridge-method" && adapterChanged) return true;
      return false;
    });
    scopedBlindSpots = blindSpots.filter((item) => scope.has(item.path));
  }

  const normalize = (item) => ({
    code: item.code,
    path: item.path,
    line: item.line,
    message: item.message,
  });
  const sortedFindings = scopedFindings
    .map(normalize)
    .sort((left, right) =>
      left.path !== right.path
        ? left.path < right.path
          ? -1
          : 1
        : left.line !== right.line
          ? left.line - right.line
          : left.code < right.code
            ? -1
            : left.code > right.code
              ? 1
              : 0,
    );
  const sortedBlindSpots = scopedBlindSpots.sort((left, right) =>
    left.path !== right.path
      ? left.path < right.path
        ? -1
        : 1
      : left.line - right.line,
  );
  return {
    ok: sortedFindings.length === 0,
    findings: sortedFindings,
    blindSpots: sortedBlindSpots,
  };
}
