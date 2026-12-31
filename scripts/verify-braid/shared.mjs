// Shared paths and localhost RPC helpers for the verify-braid driver.

import {
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

export const REPO_ROOT = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
);

export const DRIVER_ROOT = path.join(REPO_ROOT, "target", "verify-braid");
export const SESSION_FILE = path.join(DRIVER_ROOT, "session.json");
export const SERVER_ENTRY = fileURLToPath(
  new URL("./session-server.mjs", import.meta.url),
);

export function ensureDir(dir) {
  mkdirSync(dir, { recursive: true });
  return dir;
}

export function readSession() {
  try {
    return JSON.parse(readFileSync(SESSION_FILE, "utf8"));
  } catch {
    return null;
  }
}

export function writeSession(session) {
  ensureDir(path.dirname(SESSION_FILE));
  writeFileSync(SESSION_FILE, `${JSON.stringify(session, null, 2)}\n`, {
    mode: 0o600,
  });
  chmodSync(SESSION_FILE, 0o600);
  return session;
}

export function removeSession() {
  try {
    unlinkSync(SESSION_FILE);
  } catch {
    // A missing pointer is already the desired state.
  }
}

export function pidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === "EPERM";
  }
}

export function tailLines(file, count = 40) {
  if (!existsSync(file)) return "";
  const lines = readFileSync(file, "utf8").trimEnd().split(/\r?\n/);
  return lines.slice(-count).join("\n");
}

async function request(session, method, urlPath, body, timeoutMs = 30_000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(`http://127.0.0.1:${session.port}${urlPath}`, {
      method,
      headers: {
        accept: "application/json",
        "content-type": "application/json",
        "x-verify-braid-token": session.token,
      },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: controller.signal,
    });
    const text = await response.text();
    let payload = null;
    try {
      payload = text ? JSON.parse(text) : null;
    } catch {
      payload = { ok: false, error: text || `HTTP ${response.status}` };
    }
    if (!response.ok) {
      return {
        ok: false,
        error: payload?.error ?? text ?? `HTTP ${response.status}`,
      };
    }
    return payload ?? { ok: true };
  } finally {
    clearTimeout(timer);
  }
}

export function health(session, timeoutMs = 3_000) {
  return request(session, "GET", "/health", undefined, timeoutMs);
}

export function sendCommand(session, command, args, timeoutMs = 120_000) {
  return request(
    session,
    "POST",
    "/command",
    { command, args },
    timeoutMs,
  );
}

export function shutdown(session, { keepEnv = false, timeoutMs = 60_000 } = {}) {
  return request(session, "POST", "/shutdown", { keepEnv }, timeoutMs);
}

export function truncate(value, limit = 4000) {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  if (text === undefined) return "";
  return text.length > limit ? `${text.slice(0, limit)}…` : text;
}

export function printJson(value) {
  process.stdout.write(`${JSON.stringify(value, null, 2)}\n`);
}
