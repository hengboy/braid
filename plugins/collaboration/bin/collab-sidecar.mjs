#!/usr/bin/env node

const roles = [
  {
    roleId: "orchestrator",
    displayName: "Orchestrator",
    canDelegate: true,
    maxChildDepth: 1,
    summary: "Coordinates scoped delegation and synthesizes the final result.",
  },
  {
    roleId: "scout",
    displayName: "Scout",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Collects bounded, evidence-backed context.",
  },
  {
    roleId: "implementer",
    displayName: "Implementer",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Implements scoped changes and verifies them.",
  },
  {
    roleId: "reviewer",
    displayName: "Reviewer",
    canDelegate: false,
    maxChildDepth: 0,
    summary: "Reviews changes independently for gaps and regressions.",
  },
];

const capabilitiesAck = [
  "thread:read",
  "thread:wakeup",
  "agent:spawn",
  "role:orchestrate",
  "worktree:manage",
  "approval:request",
  "workspace:read",
  "storage:own",
  "settings:own",
  "mcp:register",
  "notifications:show",
];

const settings = {
  auto_feedback_to_lead: true,
  default_permission_policy: "isolated_write",
};

let activated = false;
let interactionCount = 0;
let lastAction = null;

function child(kind, fields = {}) {
  return {
    kind,
    id: fields.id ?? null,
    label: fields.label ?? null,
    text: fields.text ?? null,
    tone: fields.tone ?? null,
    value: fields.value ?? null,
    action_id: fields.action_id ?? null,
    placeholder: fields.placeholder ?? null,
    children: fields.children ?? [],
  };
}

function renderNodes() {
  const feedbackLabel = settings.auto_feedback_to_lead
    ? "Auto-feedback to lead: enabled"
    : "Auto-feedback to lead: disabled";
  const roleNodes = roles.map((role) => {
    const delegation = role.canDelegate
      ? `delegates up to depth ${role.maxChildDepth}`
      : "leaf role";
    return child("card", {
      id: `role-${role.roleId}`,
      label: role.displayName,
      children: [
        child("text", { text: role.summary }),
        child("badge", {
          label: role.canDelegate ? "Coordinator" : "Worker",
          tone: role.canDelegate ? "info" : "neutral",
          value: role.roleId,
        }),
        child("kv", { label: "Delegation", value: delegation }),
      ],
    });
  });
  return [
    child("stack", {
      id: "collab-root",
      label: "Collaboration",
      children: [
        child("callout", {
          id: "collab-feedback",
          tone: settings.auto_feedback_to_lead ? "info" : "warning",
          text: feedbackLabel,
        }),
        child("kv", {
          id: "collab-policy",
          label: "Default child permission policy",
          value: settings.default_permission_policy,
        }),
        child("kv", {
          id: "collab-interactions",
          label: "Panel interactions",
          value: String(interactionCount),
        }),
        child("row", {
          id: "collab-actions",
          children: [
            child("button", {
              id: "collab-toggle-feedback",
              label: "Toggle auto-feedback",
              action_id: "collaboration.toggle_auto_feedback",
              tone: "info",
            }),
            child("button", {
              id: "collab-refresh-roles",
              label: "Refresh roles",
              action_id: "collaboration.refresh_roles",
            }),
          ],
        }),
        child("list", {
          id: "collab-roles",
          label: `Roles (${roles.length})`,
          children: roleNodes,
        }),
        child("code", {
          id: "collab-state",
          label: "Effective runtime state",
          text: JSON.stringify(
            {
              activated,
              settings,
              interaction_count: interactionCount,
              last_action: lastAction,
            },
            null,
            2,
          ),
        }),
      ],
    }),
  ];
}

function writeMessage(message, after) {
  const payload = `${JSON.stringify(message)}\n`;
  process.stdout.write(payload, () => {
    if (after) after();
  });
}

function respond(id, result, after) {
  writeMessage({ jsonrpc: "2.0", id, result }, after);
}

function respondError(id, code, message) {
  writeMessage({ jsonrpc: "2.0", id, error: { code, message } });
}

function handleRequest(message) {
  const { id, method, params } = message;
  if (typeof method !== "string") {
    respondError(id, -32600, "Invalid request: method must be a string");
    return;
  }
  const args = params && typeof params === "object" ? params : {};
  if (method === "activate") {
    if (args.settings && typeof args.settings === "object") {
      for (const key of Object.keys(settings)) {
        if (Object.prototype.hasOwnProperty.call(args.settings, key)) {
          settings[key] = args.settings[key];
        }
      }
    }
    activated = true;
    respond(id, { ok: true, capabilities_ack: capabilitiesAck });
    return;
  }
  if (method === "deactivate") {
    activated = false;
    respond(id, { ok: true }, () => process.exit(0));
    return;
  }
  if (method === "panel.render") {
    if (args.panel_id !== "collab-overview") {
      respondError(id, -32602, `Unknown panel: ${String(args.panel_id)}`);
      return;
    }
    respond(id, { title: "Collaboration", nodes: renderNodes() });
    return;
  }
  if (method === "panel.action") {
    if (args.panel_id !== "collab-overview") {
      respondError(id, -32602, `Unknown panel: ${String(args.panel_id)}`);
      return;
    }
    interactionCount += 1;
    lastAction = String(args.action_id ?? "");
    if (args.action_id === "collaboration.toggle_auto_feedback") {
      settings.auto_feedback_to_lead = !settings.auto_feedback_to_lead;
      respond(id, {
        ok: true,
        message: `Auto-feedback is now ${settings.auto_feedback_to_lead ? "enabled" : "disabled"}`,
        nodes: renderNodes(),
      });
      return;
    }
    if (args.action_id === "collaboration.refresh_roles") {
      respond(id, {
        ok: true,
        message: `Loaded ${roles.length} collaboration roles`,
        nodes: renderNodes(),
      });
      return;
    }
    respond(id, {
      ok: false,
      message: `Unknown action: ${lastAction}`,
      nodes: renderNodes(),
    });
    return;
  }
  if (method === "command.invoke") {
    if (args.command_id === "collaboration.open_roles") {
      respond(id, {
        ok: true,
        result: {
          roles: roles.map((role) => ({
            roleId: role.roleId,
            displayName: role.displayName,
            canDelegate: role.canDelegate,
            maxChildDepth: role.maxChildDepth,
          })),
          auto_feedback_to_lead: settings.auto_feedback_to_lead,
          default_permission_policy: settings.default_permission_policy,
        },
      });
      return;
    }
    respond(id, {
      ok: false,
      message: `Unknown command: ${String(args.command_id)}`,
      result: null,
    });
    return;
  }
  respondError(id, -32601, `Method not found: ${method}`);
}

let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let newline = buffer.indexOf("\n");
  while (newline !== -1) {
    const line = buffer.slice(0, newline).trim();
    buffer = buffer.slice(newline + 1);
    if (line.length > 0) {
      try {
        const message = JSON.parse(line);
        handleRequest(message);
      } catch (error) {
        process.stderr.write(`collab-sidecar parse error: ${String(error)}\n`);
      }
    }
    newline = buffer.indexOf("\n");
  }
});

process.stdin.on("end", () => {
  process.exit(0);
});
