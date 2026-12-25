import fs from "node:fs";
import path from "node:path";
import { protocol } from "electron";

/** Strict production content policy for the workbench and popover. */
export const CONTENT_SECURITY_POLICY = [
  "default-src 'self'",
  "script-src 'self'",
  "object-src 'none'",
  "base-uri 'none'",
  "connect-src 'self' http: https: ws: wss:",
  "img-src 'self' data: blob: https:",
  "font-src 'self' data:",
  "style-src 'self' 'unsafe-inline'",
].join("; ");

const MIME_TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".gif": "image/gif",
  ".webp": "image/webp",
  ".ico": "image/x-icon",
  ".wasm": "application/wasm",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".map": "application/json; charset=utf-8",
  ".txt": "text/plain; charset=utf-8",
};

/** Must run before `app.whenReady()`. */
export function registerAppPrivileges(): void {
  protocol.registerSchemesAsPrivileged([
    {
      scheme: "app",
      privileges: {
        standard: true,
        secure: true,
        supportFetchAPI: true,
        corsEnabled: true,
        stream: true,
      },
    },
  ]);
}

/** Resolve a request pathname inside `root`, rejecting traversal and escapes. */
export function resolveAssetPath(
  root: string,
  requestUrl: string,
): string | null {
  let url: URL;
  try {
    url = new URL(requestUrl);
  } catch {
    return null;
  }
  if (url.protocol !== "app:" || url.hostname !== "braid") {
    return null;
  }
  let pathname: string;
  try {
    pathname = decodeURIComponent(url.pathname);
  } catch {
    return null;
  }
  if (pathname.includes("\0")) {
    return null;
  }
  if (pathname === "/" || pathname === "") {
    pathname = "/index.html";
  }
  const relative = pathname.replace(/^\/+/, "");
  const rootPath = path.resolve(root);
  const candidate = path.resolve(rootPath, relative);
  if (
    candidate !== rootPath &&
    !candidate.startsWith(`${rootPath}${path.sep}`)
  ) {
    return null;
  }
  return candidate;
}

function notFound(): Response {
  return new Response("Not found", {
    status: 404,
    headers: { "content-type": "text/plain; charset=utf-8" },
  });
}

function forbidden(): Response {
  return new Response("Forbidden", {
    status: 403,
    headers: { "content-type": "text/plain; charset=utf-8" },
  });
}

/** Serve the built renderer only from `app://braid` with the strict CSP. */
export function registerAppProtocol(rootDir: string): void {
  protocol.handle("app", async (request) => {
    if (request.method !== "GET" && request.method !== "HEAD") {
      return new Response("Method not allowed", { status: 405 });
    }
    const resolved = resolveAssetPath(rootDir, request.url);
    if (resolved === null) {
      return request.url.startsWith("app://braid") ? forbidden() : notFound();
    }
    let filePath = resolved;
    try {
      const stat = await fs.promises.stat(filePath);
      if (stat.isDirectory()) {
        filePath = path.join(filePath, "index.html");
      }
    } catch {
      return notFound();
    }
    try {
      const body = await fs.promises.readFile(filePath);
      const contentType =
        MIME_TYPES[path.extname(filePath).toLowerCase()] ??
        "application/octet-stream";
      const headers = new Headers({
        "content-type": contentType,
        "content-security-policy": CONTENT_SECURITY_POLICY,
        "x-content-type-options": "nosniff",
        "cache-control": "no-cache",
      });
      return new Response(request.method === "HEAD" ? null : body, {
        status: 200,
        headers,
      });
    } catch {
      return notFound();
    }
  });
}
