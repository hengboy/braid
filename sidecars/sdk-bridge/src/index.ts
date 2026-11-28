import { createInterface } from "node:readline";
import type { Options } from "@anthropic-ai/claude-agent-sdk";
import { query } from "@anthropic-ai/claude-agent-sdk";
import { createSdkMcpServer } from "@anthropic-ai/claude-agent-sdk/core";
import { createNdjsonBridge, SessionManager } from "./bridge";

/**
 * Entry point: one long-lived process serving NDJSON over stdin/stdout for
 * every turn the host routes to the `claude_sdk` provider.
 */
const manager = new SessionManager({
  claudePath: process.env.BRAID_CLAUDE_PATH,
  createMcpServer: () =>
    createSdkMcpServer({ name: "braid", version: "0.1.0" }),
  // The manager builds a structural option object; the SDK owns the exact
  // declaration type, so the narrowing cast stays at this boundary.
  queryFn: ({ prompt, options }) =>
    query({ prompt, options: options as unknown as Options }),
});

const lines = createInterface({
  input: process.stdin,
  crlfDelay: Number.POSITIVE_INFINITY,
});

async function* inputLines(): AsyncIterable<string> {
  for await (const line of lines) yield `${line}\n`;
}

await createNdjsonBridge(manager, inputLines(), (line) => {
  process.stdout.write(line);
});
