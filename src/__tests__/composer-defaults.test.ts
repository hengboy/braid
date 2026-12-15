import type { ComposerDefaultPreferences } from "@braid/client-runtime";
import type {
  ModelDescriptor,
  PermissionMode,
  ProviderSummary,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import {
  type ResolvedComposerDefaults,
  resolveComposerDefaults,
} from "../features/thread/composerDefaults";

// --- minimal protocol-shaped fixtures -------------------------------------

function model(
  modelId: string,
  overrides: Partial<ModelDescriptor> = {},
): ModelDescriptor {
  return {
    model_id: modelId,
    display_name: modelId,
    reasoning_efforts: [],
    default_reasoning_effort: null,
    ...overrides,
  };
}

function provider(
  providerId: string,
  overrides: Partial<ProviderSummary> = {},
): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: providerId,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: [
        "supervised",
        "auto_accept_edits",
        "auto",
        "full_access",
      ],
    },
    models: [model(`${providerId}-model`)],
    ...overrides,
  };
}

/** A provider whose model listing failed: placeholder only, unverified. */
function placeholderProvider(
  providerId: string,
  overrides: Partial<ProviderSummary> = {},
): ProviderSummary {
  return provider(providerId, {
    models: [
      model(`${providerId}/default`, { default_reasoning_effort: "medium" }),
    ],
    catalog_is_authoritative: false,
    ...overrides,
  });
}

type Case = {
  name: string;
  stored: ComposerDefaultPreferences | undefined;
  providers: ProviderSummary[];
  expected: ResolvedComposerDefaults;
};

describe("resolveComposerDefaults", () => {
  const cases: Case[] = [
    {
      // The 2026-12-14 incident: the host only had its neutral placeholder, so
      // the model and effort were replaced with opencode/default + medium. The
      // stored provider is no longer listed, so it follows the normal fallback,
      // but the unverified catalog may not retire the remembered model.
      name: "placeholder-only catalog keeps the stored model and effort",
      stored: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: "high",
        permissionMode: "auto",
      },
      providers: [placeholderProvider("opencode")],
      expected: {
        providerId: "opencode",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: "high",
        permissionMode: "auto",
      },
    },
    {
      name: "empty provider list keeps the stored posture and null effort",
      stored: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: null,
        permissionMode: "full_access",
      },
      providers: [],
      expected: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: null,
        permissionMode: "full_access",
      },
    },
    {
      name: "empty provider list keeps a stored non-null effort",
      stored: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      providers: [],
      expected: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
    },
    {
      name: "authoritative catalog retires an absent stored model",
      stored: {
        providerId: "codex",
        modelId: "gpt-4",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      providers: [
        provider("codex", {
          models: [
            model("gpt-5", {
              reasoning_efforts: ["low", "medium", "high"],
              default_reasoning_effort: "medium",
            }),
          ],
        }),
      ],
      expected: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "medium",
        permissionMode: "supervised",
      },
    },
    {
      name: "authoritative catalog keeps a stored effort the model lists",
      stored: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
      providers: [
        provider("codex", {
          models: [
            model("gpt-5", {
              reasoning_efforts: ["low", "high"],
              default_reasoning_effort: "low",
            }),
          ],
        }),
      ],
      expected: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
    },
    {
      name: "authoritative catalog drops a stored effort the model omits",
      stored: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      providers: [
        provider("codex", {
          models: [
            model("gpt-5", {
              reasoning_efforts: ["low", "medium"],
              default_reasoning_effort: "medium",
            }),
          ],
        }),
      ],
      expected: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "medium",
        permissionMode: "supervised",
      },
    },
    {
      name: "no stored model resolves the only offered model",
      stored: undefined,
      providers: [placeholderProvider("opencode")],
      expected: {
        providerId: "opencode",
        modelId: "opencode/default",
        reasoningEffort: "medium",
        permissionMode: "supervised",
      },
    },
    {
      name: "a provider without reasoning support keeps a null effort",
      stored: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      providers: [
        provider("codex", {
          capabilities: {
            ...provider("codex").capabilities,
            supports_reasoning_effort: false,
          },
          models: [
            model("gpt-5", {
              reasoning_efforts: ["high"],
              default_reasoning_effort: "high",
            }),
          ],
        }),
      ],
      expected: {
        providerId: "codex",
        modelId: "gpt-5",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
    },
    {
      name: "permission mode is clamped to the resolved provider declaration",
      stored: {
        providerId: "gateway",
        modelId: "deepseek-v4.1-flash",
        reasoningEffort: null,
        permissionMode: "auto",
      },
      providers: [
        provider("gateway", {
          capabilities: {
            ...provider("gateway").capabilities,
            permission_modes: ["supervised", "full_access"] as PermissionMode[],
          },
        }),
      ],
      expected: {
        providerId: "gateway",
        modelId: "gateway-model",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
    },
  ];

  it.each(cases)("$name", ({ stored, providers, expected }) => {
    expect(resolveComposerDefaults(stored, providers)).toEqual(expected);
  });
});
