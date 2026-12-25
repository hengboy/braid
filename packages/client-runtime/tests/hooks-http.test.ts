import { describe, expect, it } from "vitest";
import { type HooksConfigResponse, HttpClient } from "../src/http-client";

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

const config: HooksConfigResponse = {
  editable: true,
  hooks: [
    {
      id: "notify",
      event: "turn.ended",
      when: "always",
      command: "/bin/sh",
      args: ["-c", "echo done"],
      cwd: "host",
      timeout_secs: 5,
      enabled: true,
    },
  ],
};

describe("hooks HTTP methods", () => {
  it("reads, updates and reloads hooks through the host endpoints", async () => {
    const calls: Array<{ url: string; init?: RequestInit }> = [];
    const client = new HttpClient({
      baseUrl: "https://host.example/",
      token: "secret-token",
      fetchImpl: async (url, init) => {
        calls.push({ url, init });
        return jsonResponse(200, config);
      },
    });

    await expect(client.getHooks()).resolves.toEqual(config);
    await expect(client.updateHooks("[[hooks]]\n")).resolves.toEqual(config);
    await expect(client.reloadHooks()).resolves.toEqual(config);

    expect(calls.map((call) => call.url)).toEqual([
      "https://host.example/api/hooks",
      "https://host.example/api/hooks",
      "https://host.example/api/hooks/reload",
    ]);
    expect(calls.map((call) => call.init?.method)).toEqual([
      "GET",
      "PUT",
      "POST",
    ]);
    expect(calls[1]?.init?.body).toBe(
      JSON.stringify({ contents: "[[hooks]]\n" }),
    );
    for (const call of calls) {
      expect(
        (call.init?.headers as Record<string, string> | undefined)
          ?.authorization,
      ).toBe("Bearer secret-token");
    }
  });

  it("surfaces validation failures as HttpError with the server message", async () => {
    const client = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: async () =>
        jsonResponse(400, {
          code: "validation_failed",
          message: "invalid hooks document",
          detail: null,
        }),
    });
    await expect(client.updateHooks("bad")).rejects.toMatchObject({
      status: 400,
      code: "validation_failed",
      message: "invalid hooks document",
    });
  });
});
