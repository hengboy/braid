import type { UpdateJob } from "@braid/protocol-ts";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { useUpdateCenter } from "../features/host-status/useUpdateCenter";
import { I18nProvider, type Language } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";

function ZhWrapper({ children }: { children: ReactNode }) {
  return <I18nProvider language="zh">{children}</I18nProvider>;
}

function createSwitchableWrapper() {
  let setLanguage: (next: Language) => void = () => {};
  function SwitchableWrapper({ children }: { children: ReactNode }) {
    const [language, updateLanguage] = useState<Language>("en");
    setLanguage = updateLanguage;
    return <I18nProvider language={language}>{children}</I18nProvider>;
  }
  return {
    Wrapper: SwitchableWrapper,
    switchTo: (next: Language) => {
      act(() => {
        setLanguage(next);
      });
    },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

describe("useUpdateCenter localization", () => {
  it("reports an invalid check result in the provider language", async () => {
    const client = {
      hostId: "local-host",
      submit: vi.fn(async () => ({}) as unknown),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: ZhWrapper },
    );

    await waitFor(() =>
      expect(result.current.checkError).toBe("服务商更新检查返回了无效结果。"),
    );
  });

  it("reports a rejected provider update start in the provider language", async () => {
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        if (command.method === "provider_update_check") {
          return { providers: [] };
        }
        if (command.method === "provider_update_start") {
          return { status: "rejected", reason: "busy" };
        }
        return {};
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: ZhWrapper },
    );
    await waitFor(() => expect(result.current.checking).toBe(false));

    let outcomeError: string | null = null;
    await act(async () => {
      const outcome = await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: "2.0.0",
        availability: "available",
        command: "npm install -g @openai/codex",
        command_digest: "sha256:abc",
      });
      outcomeError = outcome.error;
    });
    expect(outcomeError).toBe("另一个服务商更新已在运行（忙碌）。");
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "另一个服务商更新已在运行（忙碌）。",
    });
  });

  it("keeps provider update state and polling across a language switch and localizes fresh errors", async () => {
    const { Wrapper, switchTo } = createSwitchableWrapper();
    const secondStatus = deferred<UpdateJob>();
    let checkCalls = 0;
    let statusCalls = 0;
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        switch (command.method) {
          case "provider_update_check":
            checkCalls += 1;
            return {
              providers: [
                {
                  provider_id: "codex",
                  installed_version: "1.0.0",
                  latest_version: "2.0.0",
                  availability: "available",
                  command: "npm install -g @openai/codex",
                  command_digest: "sha256:abc",
                },
              ],
            };
          case "provider_update_start":
            return { status: "accepted", job_id: "job-1" };
          case "provider_update_status":
            statusCalls += 1;
            if (statusCalls === 1) {
              return {
                job_id: "job-1",
                provider_id: "codex",
                status: "running",
                output_tail: "",
                restart_advisory: null,
              };
            }
            return secondStatus.promise;
          default:
            return {};
        }
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: Wrapper },
    );
    await waitFor(() => expect(result.current.checking).toBe(false));
    expect(checkCalls).toBe(1);

    const check = {
      provider_id: "codex",
      installed_version: "1.0.0",
      latest_version: "2.0.0",
      availability: "available" as const,
      command: "npm install -g @openai/codex",
      command_digest: "sha256:abc",
    };
    let startPromise: Promise<unknown> = Promise.resolve();
    act(() => {
      startPromise = result.current.startProviderUpdate(check);
    });
    await waitFor(() => expect(statusCalls).toBe(2));
    expect(result.current.runningProviderId).toBe("codex");
    expect(result.current.providerJob?.status).toBe("running");

    switchTo("zh");
    expect(checkCalls).toBe(1);
    expect(result.current.runningProviderId).toBe("codex");
    expect(result.current.providerJob?.status).toBe("running");

    await act(async () => {
      secondStatus.resolve({
        job_id: "job-1",
        provider_id: "codex",
        status: "succeeded",
        output_tail: "installed codex 2.0.0",
        restart_advisory: null,
      });
      await startPromise;
    });
    expect(result.current.providerJob).toMatchObject({
      status: "succeeded",
      output_tail: "installed codex 2.0.0",
    });
    expect(result.current.runningProviderId).toBeNull();

    await act(async () => {
      const outcome = await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: null,
        latest_version: null,
        availability: "unknown",
        command: null,
        command_digest: null,
      });
      expect(outcome.error).toBe("此服务商没有已确认的更新命令。");
    });
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "此服务商没有已确认的更新命令。",
    });
  });

  it("retranslates an existing check error in both directions without re-checking", async () => {
    const { Wrapper, switchTo } = createSwitchableWrapper();
    let checkCalls = 0;
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        if (command.method === "provider_update_check") {
          checkCalls += 1;
        }
        return {};
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: Wrapper },
    );
    await waitFor(() =>
      expect(result.current.checkError).toBe(
        "The provider update check returned an invalid result.",
      ),
    );
    expect(checkCalls).toBe(1);

    switchTo("zh");
    expect(result.current.checkError).toBe("服务商更新检查返回了无效结果。");
    expect(checkCalls).toBe(1);

    switchTo("en");
    expect(result.current.checkError).toBe(
      "The provider update check returned an invalid result.",
    );
    expect(checkCalls).toBe(1);
  });

  it("retranslates a rejected start error while preserving loaded checks", async () => {
    const { Wrapper, switchTo } = createSwitchableWrapper();
    let checkCalls = 0;
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        if (command.method === "provider_update_check") {
          checkCalls += 1;
          return { providers: [] };
        }
        if (command.method === "provider_update_start") {
          return { status: "rejected", reason: "busy" };
        }
        return {};
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: Wrapper },
    );
    await waitFor(() => expect(result.current.checking).toBe(false));
    expect(result.current.checks).toEqual([]);

    await act(async () => {
      const outcome = await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: "2.0.0",
        availability: "available",
        command: "npm install -g @openai/codex",
        command_digest: "sha256:abc",
      });
      expect(outcome.error).toBe(
        "Another provider update is already running (busy).",
      );
    });
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "Another provider update is already running (busy).",
    });

    switchTo("zh");
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "另一个服务商更新已在运行（忙碌）。",
    });
    expect(result.current.checks).toEqual([]);
    expect(checkCalls).toBe(1);

    switchTo("en");
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "Another provider update is already running (busy).",
    });
    expect(result.current.checks).toEqual([]);
    expect(checkCalls).toBe(1);
  });

  it("retranslates a no-command start error while preserving the completed job", async () => {
    const { Wrapper, switchTo } = createSwitchableWrapper();
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        if (command.method === "provider_update_check") {
          return { providers: [] };
        }
        if (command.method === "provider_update_start") {
          return { status: "accepted", job_id: "job-1" };
        }
        if (command.method === "provider_update_status") {
          return {
            job_id: "job-1",
            provider_id: "codex",
            status: "succeeded",
            output_tail: "installed codex 2.0.0",
            restart_advisory: null,
          };
        }
        return {};
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: Wrapper },
    );
    await waitFor(() => expect(result.current.checking).toBe(false));

    await act(async () => {
      await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: "2.0.0",
        availability: "available",
        command: "npm install -g @openai/codex",
        command_digest: "sha256:abc",
      });
    });
    expect(result.current.providerJob?.status).toBe("succeeded");

    await act(async () => {
      const outcome = await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: null,
        availability: "unknown",
        command: null,
        command_digest: null,
      });
      expect(outcome.error).toBe(
        "This provider has no confirmed update command.",
      );
    });
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "This provider has no confirmed update command.",
    });
    expect(result.current.providerJob?.status).toBe("succeeded");

    switchTo("zh");
    expect(result.current.startError).toEqual({
      providerId: "codex",
      message: "此服务商没有已确认的更新命令。",
    });
    expect(result.current.providerJob).toMatchObject({
      status: "succeeded",
      output_tail: "installed codex 2.0.0",
    });
  });

  it("keeps host-supplied raw error text verbatim in zh", async () => {
    const client = {
      hostId: "local-host",
      submit: vi.fn(async (command: Record<string, unknown>) => {
        if (command.method === "provider_update_check") {
          throw new Error("500 provider check failed");
        }
        if (command.method === "provider_update_start") {
          throw new Error(
            "The provider update start returned an invalid result.",
          );
        }
        return {};
      }),
    };
    const { result } = renderHook(
      () => useUpdateCenter(client, makeHostDescriptor()),
      { wrapper: ZhWrapper },
    );
    await waitFor(() =>
      expect(result.current.checkError).toBe("500 provider check failed"),
    );

    await act(async () => {
      const outcome = await result.current.startProviderUpdate({
        provider_id: "codex",
        installed_version: "1.0.0",
        latest_version: "2.0.0",
        availability: "available",
        command: "npm install -g @openai/codex",
        command_digest: "sha256:abc",
      });
      expect(outcome.error).toBe(
        "The provider update start returned an invalid result.",
      );
    });
    expect(result.current.providerError).toBe(
      "The provider update start returned an invalid result.",
    );
  });
});
