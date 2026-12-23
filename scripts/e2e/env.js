// Isolated sandbox factory for the fixed browser E2E suites.
//
// One run owns one throwaway root under the OS temp directory. Inside it live an
// isolated HOME, a real Git project (`e2e-repo`) with a local bare origin, a
// non-Git control project (`e2e-plain`), a binary staging directory without
// `dist/`, deterministic provider shims and every host log. Hosts run in their
// own process group so cleanup reaches real descendant processes.

import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import { createFakeProviders } from "./fake-providers.js";

export const DEFAULT_TIMEOUT = 30_000;
export const LONG_TIMEOUT = 90_000;
const MAX_LOG_LINES = 600;

const activeSandboxes = new Set();
let signalHandlersInstalled = false;

/** Runs Git with commit signing disabled, which keeps throwaway commits deterministic. */
export function runGit(args, cwd, options = {}) {
  const result = spawnSync("git", ["-c", "commit.gpgsign=false", ...args], {
    cwd,
    encoding: "utf8",
    ...options,
  });
  if (result.status !== 0) {
    throw new Error(
      `git ${args.join(" ")} failed in ${cwd}: ${result.stderr || result.stdout}`,
    );
  }
  return result.stdout.trim();
}

/** Locates the compiled CLI and the built workbench bundle. */
export function locateArtifacts(repoRoot) {
  const distIndex = path.join(repoRoot, "dist", "index.html");
  if (!existsSync(distIndex)) {
    throw new Error(
      `Missing built web bundle: ${distIndex}. Run 'pnpm build' or pass --build.`,
    );
  }
  const debugBin = path.join(repoRoot, "target", "debug", "braid");
  const releaseBin = path.join(repoRoot, "target", "release", "braid");
  const binary = existsSync(debugBin)
    ? debugBin
    : existsSync(releaseBin)
      ? releaseBin
      : null;
  if (!binary) {
    throw new Error(
      `Missing built braid binary (${debugBin} or ${releaseBin}). Run 'BRAID_REQUIRE_EMBEDDED_WEB_DIST=1 cargo build -p braid-cli --locked' or pass --build.`,
    );
  }
  return { distIndex, binary };
}

/** Builds the workbench bundle and the embedded-binary CLI when asked. */
export function buildArtifacts(repoRoot) {
  console.log("E2E build: pnpm build");
  const web = spawnSync("pnpm", ["build"], {
    cwd: repoRoot,
    stdio: "inherit",
  });
  if (web.status !== 0) throw new Error("pnpm build failed");
  console.log("E2E build: cargo build -p braid-cli --locked");
  const cli = spawnSync("cargo", ["build", "-p", "braid-cli", "--locked"], {
    cwd: repoRoot,
    stdio: "inherit",
    env: { ...process.env, BRAID_REQUIRE_EMBEDDED_WEB_DIST: "1" },
  });
  if (cli.status !== 0) throw new Error("cargo build -p braid-cli failed");
}

/** Newest modification time of a source tree, ignoring build output. */
function newestMtime(root, extensions) {
  let newest = 0;
  const walk = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (
        entry.name === "node_modules" ||
        entry.name === "target" ||
        entry.name === "dist" ||
        entry.name === ".git"
      ) {
        continue;
      }
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (extensions.some((ext) => entry.name.endsWith(ext))) {
        newest = Math.max(newest, statSync(full).mtimeMs);
      }
    }
  };
  walk(root);
  return newest;
}

/**
 * Warns when an artifact is older than the sources it embeds. This is a
 * freshness hint, never a silent skip: `--skip-freshness-check` silences it.
 */
export function freshnessReport(repoRoot, artifacts) {
  const warnings = [];
  const webNewest = newestMtime(path.join(repoRoot, "src"), [
    ".ts",
    ".tsx",
    ".css",
  ]);
  const distMtime = statSync(artifacts.distIndex).mtimeMs;
  if (webNewest > distMtime) {
    warnings.push(
      `dist/ is older than src/ (${new Date(distMtime).toISOString()} < ${new Date(webNewest).toISOString()}); run --build`,
    );
  }
  const rustNewest = Math.max(
    newestMtime(path.join(repoRoot, "crates"), [".rs", ".toml"]),
    newestMtime(path.join(repoRoot, "src-tauri"), [".rs", ".toml"]),
  );
  const binMtime = statSync(artifacts.binary).mtimeMs;
  if (rustNewest > binMtime) {
    warnings.push(
      `braid binary is older than crates/ (${new Date(binMtime).toISOString()} < ${new Date(rustNewest).toISOString()}); run --build`,
    );
  }
  return warnings;
}

/** Parses the two banner lines `braid serve` prints on startup. */
export function parseServeBanner(lines) {
  let address = null;
  let code = null;
  for (const line of lines) {
    const trimmed = line.trim();
    const listeningPrefix = "braid listening on http://";
    if (trimmed.startsWith(listeningPrefix)) {
      address = trimmed.slice(listeningPrefix.length).trim();
    }
    const pairingPrefix = "pairing code: ";
    if (trimmed.startsWith(pairingPrefix)) {
      code = trimmed.slice(pairingPrefix.length).trim();
    }
  }
  return { address, code };
}

/** Picks a still-free loopback port so a host can restart on the same URL. */
export async function freeLoopbackPort() {
  const { createServer } = await import("node:net");
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => {
        if (port === 0) reject(new Error("no free loopback port"));
        else resolve(port);
      });
    });
  });
}

/** Writes the host configuration shared by every host in this sandbox. */
function writeHostConfig(home, { projectsDirectory }) {
  const dataDir = path.join(home, ".braid");
  mkdirSync(dataDir, { recursive: true });
  const config = [
    `projects_directory = ${JSON.stringify(projectsDirectory)}`,
    "checkpoint_max_file_bytes = 1024",
    "",
  ].join("\n");
  writeFileSync(path.join(dataDir, "config.toml"), config);
}

/**
 * Creates the throwaway Git project the suites treat as their main line.
 * `origin` stays a GitHub URL so forge reads are allowed, while
 * `pushInsteadOf` sends real pushes to the local bare repository.
 */
function createE2eRepo(root, originRoot) {
  mkdirSync(root, { recursive: true });
  runGit(["init", "-b", "main"], root);
  runGit(["config", "user.email", "e2e@example.test"], root);
  runGit(["config", "user.name", "Braid E2E"], root);
  writeFileSync(
    path.join(root, "README.md"),
    "# e2e-repo\n\nDeterministic fixture project for Braid browser E2E.\n",
  );
  mkdirSync(path.join(root, "src"), { recursive: true });
  writeFileSync(
    path.join(root, "src", "app.ts"),
    "export const answer = 42;\n",
  );
  mkdirSync(path.join(root, "docs"), { recursive: true });
  writeFileSync(
    path.join(root, "docs", "guide.md"),
    "# Guide\n\n- first\n- second\n",
  );
  for (let index = 1; index <= 30; index += 1) {
    writeFileSync(
      path.join(root, `page-${String(index).padStart(2, "0")}.txt`),
      `line ${index}\n`,
    );
  }
  runGit(["add", "."], root);
  runGit(["commit", "-m", "baseline"], root);

  mkdirSync(path.dirname(originRoot), { recursive: true });
  runGit(["init", "--bare", originRoot], path.dirname(originRoot));
  const remote = "https://github.com/braid-e2e/e2e-repo.git";
  runGit(["config", `url.${originRoot}.pushInsteadOf`, remote], root);
  runGit(["remote", "add", "origin", remote], root);
  runGit(["push", "-u", "origin", "main"], root);
}

function createPlainDir(root) {
  mkdirSync(root, { recursive: true });
  writeFileSync(path.join(root, "notes.txt"), "plain directory\n");
  writeFileSync(path.join(root, "todo.md"), "- not a git repository\n");
}

const AGENT_HISTORY_CLAUDE_MODEL = "claude-sonnet-4-5-e2e";

function isoAt(ms) {
  return new Date(ms).toISOString();
}

/** Encodes a project path the way Claude Code names its history directory. */
function encodeClaudeProjectDir(root) {
  return root.replace(/[/\\:]/g, "-");
}

/** Writes one Claude Code session JSONL with two user/assistant turns. */
function writeClaudeSessionFixture(
  filePath,
  { cwd, sessionId, baseMs, userTexts, assistantTexts },
) {
  const lines = [];
  for (let index = 0; index < userTexts.length; index += 1) {
    const userAt = baseMs + index * 5_000;
    const assistantAt = userAt + 1_500;
    lines.push(
      JSON.stringify({
        type: "user",
        cwd,
        sessionId,
        timestamp: isoAt(userAt),
        message: { role: "user", content: userTexts[index] },
      }),
    );
    lines.push(
      JSON.stringify({
        type: "assistant",
        cwd,
        sessionId,
        timestamp: isoAt(assistantAt),
        message: {
          role: "assistant",
          model: AGENT_HISTORY_CLAUDE_MODEL,
          content: [{ type: "text", text: assistantTexts[index] }],
        },
      }),
    );
  }
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, `${lines.join("\n")}\n`);
}

/** Writes one Codex rollout JSONL with a session header and message items. */
function writeCodexSessionFixture(
  filePath,
  { cwd, sessionId, baseMs, userTexts, assistantTexts },
) {
  const lines = [
    JSON.stringify({
      timestamp: isoAt(baseMs),
      type: "session_meta",
      payload: {
        id: sessionId,
        cwd,
        timestamp: isoAt(baseMs),
        originator: "codex_cli_rs",
        cli_version: "0.0.0-e2e",
      },
    }),
  ];
  for (let index = 0; index < userTexts.length; index += 1) {
    const userAt = baseMs + index * 5_000;
    const assistantAt = userAt + 1_500;
    lines.push(
      JSON.stringify({
        timestamp: isoAt(userAt),
        type: "response_item",
        payload: {
          type: "message",
          role: "user",
          content: [{ type: "input_text", text: userTexts[index] }],
        },
      }),
    );
    lines.push(
      JSON.stringify({
        timestamp: isoAt(assistantAt),
        type: "response_item",
        payload: {
          type: "message",
          role: "assistant",
          content: [{ type: "output_text", text: assistantTexts[index] }],
        },
      }),
    );
  }
  mkdirSync(path.dirname(filePath), { recursive: true });
  writeFileSync(filePath, `${lines.join("\n")}\n`);
}

/**
 * Terminates Chromium process groups recorded inside one sandbox. The browser
 * engine runs Chromium in its own session (`setsid`), so force-killing the host
 * process group leaves those children alive unless their pid records are
 * reaped before the sandbox directory is removed.
 */
function terminateSandboxBrowsers(root) {
  const profilesRoot = path.join(root, "home", ".braid", "browser-profiles");
  const pgids = new Set();
  const stack = [profilesRoot];
  while (stack.length > 0) {
    const dir = stack.pop();
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        stack.push(full);
        continue;
      }
      if (entry.name !== ".braid-chrome.pid") continue;
      try {
        const record = JSON.parse(readFileSync(full, "utf8"));
        const pgid = Number(record.pgid ?? record.pid);
        if (Number.isInteger(pgid) && pgid > 1) pgids.add(pgid);
      } catch {
        // Ignore raced or malformed pid records from already-stopped browsers.
      }
    }
  }
  if (pgids.size === 0) return;
  const signal = (name) => {
    for (const pgid of pgids) {
      try {
        process.kill(-pgid, name);
      } catch {
        try {
          process.kill(pgid, name);
        } catch {
          // Process already exited.
        }
      }
    }
  };
  signal("SIGTERM");
  const deadline = Date.now() + 500;
  while (Date.now() < deadline) {
    let alive = false;
    for (const pgid of pgids) {
      try {
        process.kill(-pgid, 0);
        alive = true;
        break;
      } catch {
        // Group is gone.
      }
    }
    if (!alive) break;
    spawnSync("sleep", ["0.05"]);
  }
  signal("SIGKILL");
  const killDeadline = Date.now() + 500;
  while (Date.now() < killDeadline) {
    let alive = false;
    for (const pgid of pgids) {
      try {
        process.kill(-pgid, 0);
        alive = true;
        break;
      } catch {
        // Group is gone.
      }
    }
    if (!alive) break;
    spawnSync("sleep", ["0.02"]);
  }
}

function installSignalHandlers() {
  if (signalHandlersInstalled) return;
  signalHandlersInstalled = true;
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.on(signal, () => {
      for (const sandbox of activeSandboxes) {
        sandbox.killHostsSync();
        if (!sandbox.keepEnv) {
          try {
            rmSync(sandbox.root, { recursive: true, force: true });
          } catch {
            // Best effort on the way out.
          }
        }
      }
      process.exit(signal === "SIGINT" ? 130 : 143);
    });
  }
  process.on("exit", () => {
    for (const sandbox of activeSandboxes) sandbox.killHostsSync();
  });
}

/**
 * Creates one complete sandbox. Every field is safe to log: it holds paths and
 * provider state only.
 */
export async function createSandbox({
  repoRoot,
  build = false,
  skipFreshnessCheck = false,
  keepEnv = false,
  keepOnFail = false,
  live = false,
  logDir,
} = {}) {
  if (!repoRoot) throw new Error("createSandbox requires repoRoot");
  if (build) buildArtifacts(repoRoot);
  const artifacts = locateArtifacts(repoRoot);
  const freshnessWarnings = skipFreshnessCheck
    ? []
    : freshnessReport(repoRoot, artifacts);
  for (const warning of freshnessWarnings)
    console.warn(`E2E freshness: ${warning}`);

  const stamp = new Date()
    .toISOString()
    .replace(/[-:]/g, "")
    .replace(/\..*/, "");
  const root = realpathSync(
    mkdtempSync(path.join(tmpdir(), `braid-e2e-run-${stamp}-`)),
  );
  const home = path.join(root, "home");
  const projectsRoot = path.join(root, "projects");
  const repoRootPath = path.join(projectsRoot, "e2e-repo");
  const plainRoot = path.join(projectsRoot, "e2e-plain");
  const originRoot = path.join(root, "origins", "e2e-repo.git");
  const stageDir = path.join(root, "stage");
  const controlDir = path.join(root, "control");
  const hostLogDir = logDir ?? path.join(root, "logs");
  const binDir = path.join(root, "bin");

  for (const dir of [
    home,
    projectsRoot,
    stageDir,
    controlDir,
    hostLogDir,
    binDir,
  ]) {
    mkdirSync(dir, { recursive: true });
  }
  writeHostConfig(home, {
    projectsDirectory: projectsRoot,
  });
  createE2eRepo(repoRootPath, originRoot);
  createPlainDir(plainRoot);

  /**
   * Writes real Claude Code and Codex session-history JSONL for the sandbox's
   * Git project and plain folder into one host HOME.
   */
  const writeAgentHistory = (targetHome = home) => {
    const now = Date.now();
    const repoClaudeDir = path.join(
      targetHome,
      ".claude",
      "projects",
      encodeClaudeProjectDir(repoRootPath),
    );
    for (let index = 1; index <= 3; index += 1) {
      const sessionId = `e2e-claude-repo-${index}`;
      writeClaudeSessionFixture(
        path.join(repoClaudeDir, `${sessionId}.jsonl`),
        {
          cwd: repoRootPath,
          sessionId,
          baseMs: now - 4 * 60_000 - index * 1_000,
          userTexts: [
            `E2E import hello ${index}`,
            `E2E import follow-up ${index}`,
          ],
          assistantTexts: [
            `E2E imported answer ${index}`,
            `E2E imported follow-up answer ${index}`,
          ],
        },
      );
    }
    const codexSessionId = "e2e-codex-repo-4";
    writeCodexSessionFixture(
      path.join(
        targetHome,
        ".codex",
        "sessions",
        "2026",
        "12",
        "20",
        `rollout-2026-12-20T10-00-00-${codexSessionId}.jsonl`,
      ),
      {
        cwd: repoRootPath,
        sessionId: codexSessionId,
        baseMs: now - 4 * 60_000 - 4_000,
        userTexts: ["E2E import hello 4", "E2E import follow-up 4"],
        assistantTexts: [
          "E2E imported answer 4",
          "E2E imported follow-up answer 4",
        ],
      },
    );

    const plainClaudeDir = path.join(
      targetHome,
      ".claude",
      "projects",
      encodeClaudeProjectDir(plainRoot),
    );
    const plainSessionId = "e2e-claude-plain-1";
    writeClaudeSessionFixture(
      path.join(plainClaudeDir, `${plainSessionId}.jsonl`),
      {
        cwd: plainRoot,
        sessionId: plainSessionId,
        baseMs: now - 4 * 60_000 - 5_000,
        userTexts: ["E2E plain import hello", "E2E plain import follow-up"],
        assistantTexts: [
          "E2E plain imported answer",
          "E2E plain imported follow-up answer",
        ],
      },
    );
  };
  writeAgentHistory(home);

  const stagedBinary = path.join(stageDir, "braid");
  copyFileSync(artifacts.binary, stagedBinary);
  chmodSync(stagedBinary, 0o755);

  const providers = createFakeProviders({
    repoRoot,
    binDir,
    controlDir,
    logDir: hostLogDir,
    live,
  });

  const hosts = new Map();
  let cleaned = false;
  let bindOffset = 0;

  /** Fixed loopback port when a tunnel is needed, otherwise an OS-assigned one. */
  const nextBindPort = () => {
    const base = Number(process.env.BRAID_E2E_BIND_PORT_BASE ?? 0);
    if (!Number.isFinite(base) || base <= 0) return "127.0.0.1:0";
    bindOffset += 1;
    return `127.0.0.1:${base + bindOffset - 1}`;
  };

  const stopHost = async (host, { force = false } = {}) => {
    const { child } = host;
    if (child.exitCode !== null || child.signalCode !== null) return;
    const kill = (signal) => {
      try {
        process.kill(-child.pid, signal);
      } catch {
        try {
          child.kill(signal);
        } catch {
          // Already gone.
        }
      }
    };
    kill(force ? "SIGKILL" : "SIGTERM");
    const deadline = Date.now() + (force ? 1_000 : 8_000);
    while (
      child.exitCode === null &&
      child.signalCode === null &&
      Date.now() < deadline
    ) {
      await delay(50);
    }
    if (child.exitCode === null && child.signalCode === null) {
      kill("SIGKILL");
      await delay(200);
    }
  };

  const startHost = async ({
    name = "host",
    hostHome = home,
    args = null,
    cwd = stageDir,
    extraEnv = {},
  } = {}) => {
    if (hosts.has(name)) throw new Error(`host "${name}" is already running`);
    const serveArgs = args ?? ["serve", "--bind", nextBindPort(), "--pair"];
    const lines = [];
    const logPath = path.join(hostLogDir, `${name}.log`);
    writeFileSync(logPath, "");
    const child = spawn(stagedBinary, serveArgs, {
      cwd,
      env: {
        ...process.env,
        HOME: hostHome,
        PATH: providers.childPath,
        ...extraEnv,
      },
      stdio: ["ignore", "pipe", "pipe"],
      detached: true,
    });
    const record = (chunk, stream) => {
      const text = String(chunk);
      for (const line of text.split(/\r?\n/)) {
        if (line.length > 0) {
          lines.push(line);
          if (lines.length > MAX_LOG_LINES) lines.shift();
        }
      }
      if (!cleaned) {
        try {
          writeFileSync(logPath, text, { flag: "a" });
        } catch {
          // Logging is diagnostic only.
        }
      }
      if (process.env.BRAID_E2E_VERBOSE === "1") {
        process.stdout.write(
          `[${name}${stream === "stderr" ? ":err" : ""}] ${text}`,
        );
      }
    };
    child.stdout.on("data", (chunk) => record(chunk, "stdout"));
    child.stderr.on("data", (chunk) => record(chunk, "stderr"));
    child.on("error", (error) => {
      lines.push(`spawn error: ${error.message}`);
      writeFileSync(logPath, `spawn error: ${error.message}\n`, { flag: "a" });
    });

    const waitReady = async (timeout = DEFAULT_TIMEOUT) => {
      const startedAt = Date.now();
      while (Date.now() - startedAt < timeout) {
        const parsed = parseServeBanner(lines);
        if (parsed.address && parsed.code) return parsed;
        if (child.exitCode !== null) {
          throw new Error(
            `braid serve (${name}) exited with code ${child.exitCode}.\n${lines.join("\n")}`,
          );
        }
        await delay(50);
      }
      throw new Error(
        `Timed out waiting for braid serve (${name}) banner.\n${lines.join("\n")}`,
      );
    };

    const host = {
      name,
      home: hostHome,
      child,
      lines,
      logPath,
      get baseUrl() {
        const parsed = parseServeBanner(lines);
        return parsed.address ? `http://${parsed.address}` : null;
      },
      get pairingCode() {
        return parseServeBanner(lines).code;
      },
      ready: waitReady,
      logTail(count = 20) {
        return lines.slice(-count).join("\n");
      },
      async stop(options) {
        await stopHost(host, options);
      },
      restart: async () => {
        await stopHost(host);
        hosts.delete(name);
        return startHost({ name, hostHome, args: serveArgs, cwd, extraEnv });
      },
    };
    hosts.set(name, host);
    return host;
  };

  const sandbox = {
    root,
    home,
    projectsRoot,
    repoRoot: repoRootPath,
    plainRoot,
    originRoot,
    stageDir,
    binary: stagedBinary,
    controlDir,
    binDir,
    logDir: hostLogDir,
    providers,
    artifacts,
    freshnessWarnings,
    nextBindPort,
    live,
    keepEnv,
    keepOnFail,
    failed: false,
    hosts,
    startHost,
    createHome(name = "peer") {
      const peerHome = path.join(root, `home-${name}`);
      writeHostConfig(peerHome, {
        projectsDirectory: path.join(peerHome, "projects"),
      });
      return peerHome;
    },
    writeAgentHistory,
    git(args, cwd = repoRootPath) {
      return runGit(args, cwd);
    },
    mintPairingCode(hostHome = home) {
      const result = spawnSync(stagedBinary, ["pair"], {
        env: {
          ...process.env,
          HOME: hostHome,
          PATH: providers.childPath,
        },
        encoding: "utf8",
        timeout: 20_000,
      });
      if (result.status !== 0) {
        throw new Error(
          `braid pair failed with code ${result.status}: ${result.stderr || result.stdout}`,
        );
      }
      const match = /pairing code: (\S+)/.exec(result.stdout);
      if (!match) {
        throw new Error(
          `braid pair did not print a pairing code: ${result.stdout}`,
        );
      }
      return match[1];
    },
    async pairDevice(host, deviceName = "e2e-browser") {
      const response = await fetch(`${host.baseUrl}/api/auth/pair`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          pairing_code: host.pairingCode,
          device_name: deviceName,
        }),
      });
      if (!response.ok) {
        throw new Error(`pairing redemption failed: HTTP ${response.status}`);
      }
      return response.json();
    },
    killHostsSync() {
      for (const host of hosts.values()) {
        try {
          process.kill(-host.child.pid, "SIGKILL");
        } catch {
          try {
            host.child.kill("SIGKILL");
          } catch {
            // Already gone.
          }
        }
      }
      hosts.clear();
    },
    async cleanup() {
      if (cleaned) return { cleaned: true, kept: false };
      for (const host of hosts.values()) await stopHost(host, { force: true });
      hosts.clear();
      await providers.cleanup?.();
      cleaned = true;
      const keep = keepEnv || (keepOnFail && sandbox.failed);
      if (!keep) {
        terminateSandboxBrowsers(root);
        rmSync(root, { recursive: true, force: true });
      }
      activeSandboxes.delete(sandbox);
      return { cleaned: !keep, kept: keep };
    },
  };

  await providers.ready?.();
  activeSandboxes.add(sandbox);
  installSignalHandlers();
  return sandbox;
}
