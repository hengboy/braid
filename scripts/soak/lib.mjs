// Shared Node primitives for the soak and chaos harnesses.

import fs from "node:fs";

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Authenticated JSON HTTP helper with an optional request timeout. */
export async function api(base, token, pathname, options = {}) {
  const { method = "GET", body, timeoutMs = 15000 } = options;
  const headers = { Authorization: `Bearer ${token}` };
  let payload;
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }
  const response = await fetch(`${base.replace(/\/$/, "")}${pathname}`, {
    method,
    headers,
    body: payload,
    signal: AbortSignal.timeout(timeoutMs),
  });
  const text = await response.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  return { status: response.status, ok: response.ok, text, json };
}

/** Minimal JSON-RPC 2.0 WebSocket client for the host control channel. */
export class Rpc {
  constructor(ws, defaultTimeoutMs = 15000) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
    this.opened = false;
    this.defaultTimeoutMs = defaultTimeoutMs;
    this.onEvent = null;
    ws.addEventListener("message", (event) => this.#onMessage(event.data));
    ws.addEventListener("close", () => {
      this.closed = true;
      for (const { reject, timer } of this.pending.values()) {
        clearTimeout(timer);
        reject(new Error("websocket closed"));
      }
      this.pending.clear();
    });
    ws.addEventListener("error", () => {
      this.closed = true;
    });
  }

  static connect(base, token, defaultTimeoutMs = 15000) {
    const wsUrl = `${base.replace(/\/$/, "").replace(/^http/, "ws")}/ws/rpc`;
    return new Promise((resolve, reject) => {
      let ws;
      try {
        ws = new WebSocket(wsUrl, ["braid.v1", `auth.${token}`]);
      } catch (error) {
        reject(error);
        return;
      }
      const rpc = new Rpc(ws, defaultTimeoutMs);
      const timer = setTimeout(() => {
        rpc.close();
        reject(new Error("websocket connect timeout"));
      }, 10000);
      ws.addEventListener("open", () => {
        clearTimeout(timer);
        rpc.opened = true;
        resolve(rpc);
      });
      ws.addEventListener("error", () => {
        clearTimeout(timer);
        reject(new Error("websocket connect failed"));
      });
      ws.addEventListener("close", () => {
        clearTimeout(timer);
        reject(new Error("websocket closed during connect"));
      });
    });
  }

  #onMessage(data) {
    let frame;
    try {
      frame = JSON.parse(
        typeof data === "string" ? data : Buffer.from(data).toString("utf8"),
      );
    } catch {
      return;
    }
    if (frame.id !== undefined && frame.id !== null) {
      const key = JSON.stringify(frame.id);
      const entry = this.pending.get(key);
      if (entry) {
        this.pending.delete(key);
        clearTimeout(entry.timer);
        if (frame.error) {
          entry.reject(
            new Error(`${frame.error.message || "rpc error"} (${frame.error.code})`),
          );
        } else {
          entry.resolve(frame.result);
        }
      }
      return;
    }
    if (frame.method === "braid.event" && this.onEvent) {
      try {
        this.onEvent(frame);
      } catch {
        // Event observers must not break the socket loop.
      }
    }
  }

  request(method, params, timeoutMs = this.defaultTimeoutMs) {
    if (this.closed) return Promise.reject(new Error("websocket is closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(JSON.stringify(id));
        reject(new Error(`rpc timeout: ${method}`));
      }, timeoutMs);
      this.pending.set(JSON.stringify(id), { resolve, reject, timer });
      try {
        this.ws.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(JSON.stringify(id));
        reject(error);
      }
    });
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // Already closed.
    }
  }
}

export async function hello(rpc, name = "braid-chaos") {
  return rpc.request("session.hello", {
    client_name: name,
    protocol_version: 2,
    min_compatible_protocol: 2,
  });
}

export async function ensureNoProject(base, token) {
  const response = await api(base, token, "/api/no-project", { method: "POST" });
  if (!response.ok) {
    throw new Error(
      `POST /api/no-project failed: ${response.status} ${response.text.slice(0, 200)}`,
    );
  }
  return response.json.project_id || "no-project";
}

export async function createThread(rpc, projectId, options = {}) {
  const response = await rpc.request("thread.create", {
    project_id: projectId,
    title: options.title || "chaos",
    provider: options.provider || "codex",
    model: options.model || "gpt-6-luna",
    reasoning_effort: null,
    permission_mode: options.permission_mode || "supervised",
    interaction_mode: "normal",
  });
  if (response?.status !== "accepted" || !response?.data?.thread_id) {
    throw new Error(`thread.create failed: ${JSON.stringify(response).slice(0, 300)}`);
  }
  return response.data.thread_id;
}

export function writeJson(file, value) {
  fs.writeFileSync(file, JSON.stringify(value, null, 2));
}

export function percentile(values, p) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const rank = Math.max(1, Math.ceil((sorted.length * p) / 100));
  return Number(sorted[Math.min(rank - 1, sorted.length - 1)].toFixed(2));
}
