import type { HostAccessScopeDefaults } from "@braid/protocol-ts";
import { act, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import {
  asRecord,
  createFakeClient,
  hostDescriptor,
  renderApp,
} from "./support/app-flow-harness";

const defaults: HostAccessScopeDefaults = {
  grants: [
    {
      canonical_path: "/Users/me/data",
      is_directory: true,
      access_mode: "read_only",
    },
  ],
  capabilities: ["git"],
  revision: 3,
  locked: false,
};

describe("App host access defaults cold start", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("retries loading defaults when the host descriptor arrives after a cold-start failure", async () => {
    const client = createFakeClient();
    const originalSubmit = client.submit.getMockImplementation();
    let attempts = 0;
    client.submit.mockImplementation(async (command) => {
      const record = asRecord(command);
      if (record?.method === "host_access_scope_defaults_get") {
        attempts += 1;
        if (attempts === 1) {
          throw new Error("rpc client is not connected");
        }
        return {
          command_id: String(record.command_id ?? "cmd-1"),
          status: "accepted",
          data: defaults,
          error: null,
        };
      }
      if (!originalSubmit) {
        throw new Error("fake submit implementation missing");
      }
      return originalSubmit(command);
    });

    renderApp(client);
    await waitFor(() => expect(attempts).toBe(1));
    expect(
      client.store.getState().hosts[client.hostId]?.hostAccessScopeDefaults
        .revision,
    ).toBe(0);

    act(() => {
      client.store.setHostDescriptor(client.hostId, hostDescriptor());
    });

    await waitFor(() => expect(attempts).toBe(2));
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.hostAccessScopeDefaults,
      ).toEqual(defaults),
    );
  });
});
