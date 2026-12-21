/** @vitest-environment jsdom */

import { describe, expect, it, vi } from "vitest";
import { HttpClient } from "../http-client";

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  } as unknown as Response;
}

describe("HttpClient.openFilePreview", () => {
  it("posts the request body to /api/previews and parses the response", async () => {
    const response = {
      url: "http://127.0.0.1:4321/preview/tok/index.html",
      origin: "http://127.0.0.1:4321",
      port: 4321,
    };
    const fetchImpl = vi.fn(async () => jsonResponse(response));
    const client = new HttpClient({
      baseUrl: "http://127.0.0.1:1",
      fetchImpl,
    });
    const request = {
      workspace_id: "ws-1",
      project_id: null,
      path: "index.html",
    };

    await expect(client.openFilePreview(request)).resolves.toEqual(response);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [
      string,
      RequestInit,
    ];
    expect(url).toBe("http://127.0.0.1:1/api/previews");
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual(request);
    expect((init.headers as Record<string, string>)["content-type"]).toBe(
      "application/json",
    );
  });

  it("stays callable when detached from the client", async () => {
    const response = {
      url: "http://127.0.0.1:4321/preview/tok/index.html",
      origin: "http://127.0.0.1:4321",
      port: 4321,
    };
    const fetchImpl = vi.fn(async () => jsonResponse(response));
    const client = new HttpClient({
      baseUrl: "http://127.0.0.1:1",
      fetchImpl,
    });
    const detached = client.openFilePreview;
    await expect(
      detached({ project_id: "proj-1", path: "site/index.html" }),
    ).resolves.toEqual(response);
  });
});
