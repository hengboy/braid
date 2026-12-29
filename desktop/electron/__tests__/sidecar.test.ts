import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { SidecarClient } from "../sidecar";

const readyMessage = {
  type: "ready",
  endpoint: {
    host_id: "host-1",
    ws_url: "ws://127.0.0.1:4123/ws/rpc",
    http_url: "http://127.0.0.1:4123",
    session_token: "a".repeat(64),
    proxy_url: "http://127.0.0.1:4124",
  },
  descriptor: {
    host_id: "host-1",
    display_name: "Braid",
    protocol_version: 5,
  },
  desktop_environment: {
    os: "macos",
    arch: "aarch64",
    apple_silicon: true,
  },
  desktop_preferences: {
    banners: true,
    sound: true,
    quietFocused: false,
  },
};

const cleanups: Array<() => Promise<void> | void> = [];

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) {
    await cleanup();
  }
});

describe("desktop sidecar attach transport", () => {
  it("reattaches to a detached host and keeps its endpoint across an update", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-sidecar-attach-"));
    cleanups.push(() => fs.rmSync(dir, { recursive: true, force: true }));
    const attachToken = "c".repeat(64);
    const received: Array<Record<string, unknown>> = [];
    let attachedSocket: net.Socket | null = null;
    const server = net.createServer((socket) => {
      attachedSocket = socket;
      socket.setEncoding("utf8");
      let buffer = "";
      socket.on("data", (chunk: string) => {
        buffer += chunk;
        for (;;) {
          const newline = buffer.indexOf("\n");
          if (newline === -1) {
            return;
          }
          const line = buffer.slice(0, newline).trim();
          buffer = buffer.slice(newline + 1);
          if (!line) {
            continue;
          }
          const request = JSON.parse(line) as Record<string, unknown>;
          received.push(request);
          if (request.command === "attach") {
            if (request.attach_token === attachToken) {
              socket.write(
                `${JSON.stringify({ id: request.id, ok: true, result: readyMessage })}\n`,
              );
            } else {
              socket.write(
                `${JSON.stringify({ id: request.id, ok: false, error: "attach token rejected" })}\n`,
              );
            }
          } else if (request.command === "status") {
            socket.write(
              `${JSON.stringify({
                id: request.id,
                ok: true,
                result: {
                  has_active_turn: true,
                  has_running_pty: false,
                  runtime_is_shutdown: false,
                  window_focused: false,
                },
              })}\n`,
            );
          } else if (request.command === "detach_for_update") {
            socket.write(
              `${JSON.stringify({ id: request.id, ok: true, result: null })}\n`,
            );
          } else if (request.command === "shutdown") {
            socket.write(
              `${JSON.stringify({ id: request.id, ok: true, result: null })}\n`,
            );
            socket.end();
          }
        }
      });
    });
    await new Promise<void>((resolve) =>
      server.listen(0, "127.0.0.1", resolve),
    );
    cleanups.push(
      () =>
        new Promise<void>((resolve) => {
          attachedSocket?.destroy();
          server.close(() => resolve());
        }),
    );
    const address = server.address();
    if (address === null || typeof address === "string") {
      throw new Error("expected a TCP address");
    }
    fs.writeFileSync(
      path.join(dir, "desktop-host-attach.json"),
      `${JSON.stringify({
        version: 1,
        pid: 77,
        port: address.port,
        attach_token: attachToken,
      })}\n`,
      { mode: 0o600 },
    );

    const client = new SidecarClient({
      binaryPath: path.join(dir, "missing-sidecar-binary"),
      dataDir: dir,
      onLog: () => undefined,
    });
    const ready = await client.start();
    expect(ready.endpoint.host_id).toBe("host-1");
    expect(ready.endpoint.session_token).toBe("a".repeat(64));
    expect(received[0]).toMatchObject({
      command: "attach",
      attach_token: attachToken,
    });
    const status = await client.status();
    expect(status.has_active_turn).toBe(true);
    await client.detachForUpdate();
    expect(received.at(-1)?.command).toBe("detach_for_update");
    await client.shutdown();
    expect(received.at(-1)?.command).toBe("shutdown");
  });
});
