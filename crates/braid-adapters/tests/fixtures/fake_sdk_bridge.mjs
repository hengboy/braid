// Deterministic NDJSON sidecar fixture for the Claude SDK bridge adapter.
//
// Logs each request and each `turn.start` parameter set to the configured log path. A turn id
// containing `stall` stays silent until cancelled; one containing `perm` asks for a tool approval
// and finishes after `permission.respond` carries `params.behavior === "allow"`. Any other reply
// value fails that turn. A turn id containing `perm-exit` leaves while the approval is still
// pending. Signals write an exit marker so a test can observe sidecar termination.

import { appendFileSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const argv = process.argv.slice(2);
function flag(name) {
  const index = argv.indexOf(name);
  return index >= 0 ? argv[index + 1] : undefined;
}

const logPath = process.env.FAKE_SDK_BRIDGE_LOG ?? flag("--log");
const exitMarker = process.env.FAKE_SDK_BRIDGE_EXIT_MARKER ?? flag("--exit-marker");

function log(entry) {
  if (logPath) appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

function emit(frame, flushed) {
  const encoded = `${JSON.stringify(frame)}\n`;
  if (flushed) {
    process.stdout.write(encoded, flushed);
  } else {
    process.stdout.write(encoded);
  }
}

function notification(method, turnId, extra = {}, flushed) {
  emit(
    {
      jsonrpc: "2.0",
      method,
      type: method,
      turn_id: turnId,
      params: { turn_id: turnId, ...extra },
      ...extra,
    },
    flushed,
  );
}

log({ event: "sidecar_start", pid: process.pid, argv });

function shutdown(signal) {
  if (exitMarker) {
    writeFileSync(exitMarker, `exited ${signal} ${process.pid}\n`, { flag: "a" });
  }
  process.exit(0);
}

process.on("SIGTERM", () => shutdown("SIGTERM"));
process.on("SIGINT", () => shutdown("SIGINT"));

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });

lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  log({ event: "request", request: frame });
  const method =
    typeof frame?.method === "string"
      ? frame.method
      : typeof frame?.type === "string"
        ? frame.type
        : "";
  const params = frame?.params && typeof frame.params === "object" ? frame.params : {};
  const turnId = String(params.turn_id ?? params.turnId ?? "");

  if (method === "turn.start") {
    log({ event: "turn.start", params });
    notification("turn.started", turnId);
    if (turnId.includes("stall")) {
      // Stalled turn: no further notification until the watchdog cancels it.
    } else if (turnId.includes("perm")) {
      const leavePending = turnId.includes("exit")
        ? () => setTimeout(() => shutdown("PENDING_APPROVAL"), 10)
        : undefined;
      notification(
        "permission.requested",
        turnId,
        {
          request_id: "perm-1",
          tool_name: "bash",
          input: { command: "ls" },
        },
        leavePending,
      );
    } else if (turnId.includes("question")) {
      notification("permission.requested", turnId, {
        request_id: "perm-q",
        tool_name: "AskUserQuestion",
        input: {
          questions: [
            {
              question: "Which scope should this use?",
              header: "Scope",
              multiSelect: true,
              options: [{ label: "Both", description: "Run both paths" }],
            },
            {
              question: "What should it be called?",
              header: "Name",
              multiSelect: false,
              options: [{ label: "release", description: "A release" }],
            },
          ],
        },
      });
    } else if (turnId.includes("a")) {
      notification("text.delta", turnId, { text: "A start" });
    } else {
      setTimeout(() => {
        notification("text.delta", turnId, { text: "B done" });
        notification("turn.completed", turnId, {
          usage: { input_tokens: 1, output_tokens: 1 },
        });
      }, 40);
    }
    return;
  }

  if (method === "permission.respond") {
    log({ event: "permission.respond", params });
    const respondedTurn = String(params.turn_id ?? "");
    if (respondedTurn.includes("perm") || respondedTurn.includes("question")) {
      if (params.behavior === "allow") {
        notification("text.delta", respondedTurn, { text: "done" });
        notification("turn.completed", respondedTurn, {
          usage: { input_tokens: 1, output_tokens: 1 },
        });
      } else {
        notification("turn.failed", respondedTurn, {
          error_code: "permission_denied",
          message: "permission.respond did not carry behavior=allow",
        });
      }
    }
    return;
  }

  if (method === "turn.cancel") {
    log({ event: "turn.cancel", params });
    if (turnId.includes("a")) {
      setTimeout(() => notification("turn.cancelled", turnId), 10);
    }
  }
});

lines.on("close", () => process.exit(0));
