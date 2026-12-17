import { createInterface } from "node:readline";
import type { Options } from "@anthropic-ai/claude-agent-sdk";
import { query } from "@anthropic-ai/claude-agent-sdk";
import { createNdjsonBridge, SessionManager } from "./bridge";

/**
 * Entry point: one long-lived process serving NDJSON over stdin/stdout for
 * every turn the host routes to the `claude_sdk` provider.
 *
 * Browser access is injected per turn through the host-provided environment
 * overlay (`BRAID_HOST_URL` and `BRAID_BROWSER_TOKEN`); SessionManager forwards
 * it to the host's Streamable HTTP `/mcp` or `braid mcp` stdio proxy instead
 * of registering an empty in-process server.
 */
const manager = new SessionManager({
  claudePath: process.env.BRAID_CLAUDE_PATH,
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
