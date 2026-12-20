import type {
  Activity,
  Approval,
  SubagentSummary,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  TurnItem,
} from "@braid/protocol-ts";
import { toolInputObject } from "@/components/agentic/tool-input";
import { parseQuestionHistory } from "@/components/agentic/user-input-row";
import { type Translate, translate } from "@/lib/i18n";

const englishT: Translate = (source, vars) => translate("en", source, vars);

export type RenderSegment =
  | {
      kind: "thinking";
      id: string;
      text: string;
      live: boolean;
      timestamp: number | null;
    }
  | {
      kind: "assistant_text";
      id: string;
      text: string;
      isFinal: boolean;
      timestamp: number | null;
    }
  | {
      kind: "tool_group";
      id: string;
      tools: ToolCallProgress[];
      editOnly: boolean;
      live: boolean;
      timestamp: number | null;
    }
  | {
      kind: "user_input_pending";
      id: string;
      approval: Approval;
    }
  | {
      kind: "user_input_answered";
      id: string;
      payload: unknown;
      timestamp: number | null;
    }
  | {
      kind: "subagent";
      id: string;
      run: SubagentSummary;
      roleHint?: string | null;
      promptFallback?: string | null;
    };

function pushToolSegment(
  segments: RenderSegment[],
  tool: ToolCallProgress,
  liveTurn: boolean,
): void {
  const isEdit = tool.category === "file_change";
  const isRunning = liveTurn && tool.status === "running";
  const last = segments[segments.length - 1];
  if (last && last.kind === "tool_group" && last.editOnly === isEdit) {
    last.tools.push(tool);
    last.live = last.live || isRunning;
    if (tool.finished_at ?? tool.started_at) {
      last.timestamp = tool.finished_at ?? tool.started_at ?? last.timestamp;
    }
    return;
  }
  segments.push({
    kind: "tool_group",
    id: `tools-${tool.tool_call_id}`,
    tools: [tool],
    editOnly: isEdit,
    live: isRunning,
    timestamp: tool.finished_at ?? tool.started_at ?? null,
  });
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null
    ? (value as Record<string, unknown>)
    : null;
}

function approvalIdOfActivity(activity: Activity): string | null {
  const payload = asRecord(activity.payload);
  return typeof payload?.approval_id === "string" && payload.approval_id.trim()
    ? payload.approval_id
    : null;
}

function questionFingerprint(payload: unknown): string | null {
  const rows = parseQuestionHistory(payload);
  if (rows.length === 0) {
    return null;
  }
  return rows
    .map((row) => `${row.text}\u0000${row.answer ?? ""}`)
    .join("\u0001");
}

function isQuestionTool(tool: ToolCallProgress): boolean {
  const normalized = tool.name.trim().toLowerCase();
  return (
    normalized === "question" ||
    normalized === "askuserquestion" ||
    normalized === "ask_user_question" ||
    normalized === "ask_user"
  );
}

function subagentMetaFromTools(
  tools: ToolCallProgress[],
  parentToolCallId: string | null | undefined,
): { roleHint: string | null; promptFallback: string | null } {
  if (!parentToolCallId) {
    return { roleHint: null, promptFallback: null };
  }
  const launcher = tools.find((tool) => tool.tool_call_id === parentToolCallId);
  if (!launcher) {
    return { roleHint: null, promptFallback: null };
  }
  const input = toolInputObject(launcher.input);
  const roleHint =
    (typeof input?.agent === "string" && input.agent.trim()) ||
    (typeof input?.subagent_type === "string" && input.subagent_type.trim()) ||
    (typeof input?.role === "string" && input.role.trim()) ||
    null;
  const promptFallback =
    (typeof input?.prompt === "string" && input.prompt.trim()) ||
    (typeof input?.task === "string" && input.task.trim()) ||
    (typeof input?.description === "string" && input.description.trim()) ||
    null;
  return { roleHint, promptFallback };
}

function fallbackSubagentFromItem(
  item: TurnItem,
  threadId: string,
  turnId: string,
  t: Translate,
): SubagentSummary {
  const payload = asRecord(item.payload);
  const title =
    (typeof item.text === "string" && item.text.trim()) ||
    (typeof payload?.title === "string" && payload.title.trim()) ||
    t("Subagent task");
  const status =
    payload?.status === "completed" ||
    payload?.status === "failed" ||
    payload?.status === "cancelled"
      ? payload.status
      : "running";
  return {
    subagent_id: item.subagent_id || item.item_id,
    thread_id: threadId,
    parent_turn_id: turnId,
    parent_tool_call_id: null,
    provider: typeof payload?.provider === "string" ? payload.provider : "",
    model: typeof payload?.model === "string" ? payload.model : "",
    title,
    status,
    progress: typeof payload?.progress === "string" ? payload.progress : null,
    result_preview:
      typeof payload?.result_preview === "string"
        ? payload.result_preview
        : null,
    error_code:
      typeof payload?.error_code === "string" ? payload.error_code : null,
    started_at: item.created_at,
    finished_at:
      typeof payload?.finished_at === "number" ? payload.finished_at : null,
    capabilities: {
      native_child_events: false,
      steer: false,
      cancel: false,
      child_approval: false,
      session_fork: false,
    },
    item_count: 0,
    last_sequence: 0,
    isolated_browser_only: false,
  };
}

function markFinalAssistantSegment(segments: RenderSegment[]): void {
  for (let index = segments.length - 1; index >= 0; index -= 1) {
    const segment = segments[index];
    if (segment.kind === "assistant_text") {
      segment.isFinal = true;
      return;
    }
  }
}

function buildFromItems({
  threadId,
  turnId,
  items,
  tools,
  activities,
  pendingQuestions,
  subagents,
  fallbackText,
  live,
  t,
}: {
  threadId: string;
  turnId: string;
  items: TurnItem[];
  tools: ToolCallProgress[];
  activities: Activity[];
  pendingQuestions: Approval[];
  subagents: SubagentSummary[];
  fallbackText: string | null | undefined;
  live: boolean;
  t: Translate;
}): RenderSegment[] {
  const segments: RenderSegment[] = [];
  const toolById = new Map(
    tools.map((tool) => [tool.tool_call_id, tool] as const),
  );
  const subagentById = new Map(
    subagents.map((run) => [run.subagent_id, run] as const),
  );
  const pendingByApprovalId = new Map(
    pendingQuestions.map(
      (approval) => [approval.approval_id, approval] as const,
    ),
  );
  const questionActivities = activities.filter(
    (activity) => activity.kind === "user_question",
  );
  const activityByApprovalId = new Map<string, Activity>();
  for (const activity of questionActivities) {
    const approvalId = approvalIdOfActivity(activity);
    if (approvalId) {
      activityByApprovalId.set(approvalId, activity);
    }
  }

  const consumedToolIds = new Set<string>();
  const consumedSubagentIds = new Set<string>();
  const consumedApprovalIds = new Set<string>();
  const consumedActivityIds = new Set<string>();
  const seenQuestionFingerprints = new Set<string>();
  const hasSubagentsForTurn =
    subagents.length > 0 || items.some((item) => item.kind === "subagent");
  const hasQuestionsForTurn =
    pendingQuestions.length > 0 ||
    questionActivities.length > 0 ||
    items.some((item) => item.kind === "user_question");

  for (const item of items) {
    switch (item.kind) {
      case "reasoning": {
        const text = item.text?.trim() ?? "";
        if (!text) {
          break;
        }
        segments.push({
          kind: "thinking",
          id: item.item_id,
          text,
          live: false,
          timestamp: item.created_at || null,
        });
        break;
      }
      case "assistant_text": {
        const text = item.text?.trim() ?? "";
        if (!text) {
          break;
        }
        segments.push({
          kind: "assistant_text",
          id: item.item_id,
          text,
          isFinal: false,
          timestamp: item.created_at || null,
        });
        break;
      }
      case "tool_call": {
        const toolId = item.tool_call_id;
        if (!toolId) {
          break;
        }
        const tool = toolById.get(toolId);
        if (!tool) {
          break;
        }
        consumedToolIds.add(toolId);
        // Avoid duplicating a subagent launcher or interactive question tool call
        // when dedicated timeline rows already represent them.
        if (tool.category === "subagent" && hasSubagentsForTurn) {
          break;
        }
        if (isQuestionTool(tool) && hasQuestionsForTurn) {
          break;
        }
        pushToolSegment(segments, tool, live);
        break;
      }
      case "user_question": {
        const approvalId = item.approval_id ?? null;
        if (approvalId && pendingByApprovalId.has(approvalId)) {
          const approval = pendingByApprovalId.get(approvalId)!;
          consumedApprovalIds.add(approvalId);
          segments.push({
            kind: "user_input_pending",
            id: item.item_id,
            approval,
          });
          break;
        }
        const matchedActivity = approvalId
          ? activityByApprovalId.get(approvalId)
          : undefined;
        const payload = matchedActivity?.payload ?? item.payload;
        if (matchedActivity) {
          consumedActivityIds.add(matchedActivity.activity_id);
        }
        const fp = questionFingerprint(payload);
        if (fp && !seenQuestionFingerprints.has(fp)) {
          seenQuestionFingerprints.add(fp);
          segments.push({
            kind: "user_input_answered",
            id: item.item_id,
            payload,
            timestamp: matchedActivity?.created_at ?? (item.created_at || null),
          });
        }
        break;
      }
      case "subagent": {
        const subagentId = item.subagent_id;
        const run = subagentId ? subagentById.get(subagentId) : undefined;
        if (subagentId && run) {
          consumedSubagentIds.add(subagentId);
          const meta = subagentMetaFromTools(tools, run.parent_tool_call_id);
          segments.push({
            kind: "subagent",
            id: item.item_id,
            run,
            roleHint: meta.roleHint,
            promptFallback: meta.promptFallback ?? item.text ?? null,
          });
        } else {
          const fallback = fallbackSubagentFromItem(item, threadId, turnId, t);
          consumedSubagentIds.add(fallback.subagent_id);
          segments.push({
            kind: "subagent",
            id: item.item_id,
            run: fallback,
          });
        }
        break;
      }
    }
  }

  // Reconcile any records not captured inside `items`.
  for (const run of subagents) {
    if (!consumedSubagentIds.has(run.subagent_id)) {
      const meta = subagentMetaFromTools(tools, run.parent_tool_call_id);
      segments.push({
        kind: "subagent",
        id: `subagent-${run.subagent_id}`,
        run,
        roleHint: meta.roleHint,
        promptFallback: meta.promptFallback,
      });
    }
  }
  for (const tool of tools) {
    if (consumedToolIds.has(tool.tool_call_id)) {
      continue;
    }
    if (tool.category === "subagent" && hasSubagentsForTurn) {
      continue;
    }
    if (isQuestionTool(tool) && hasQuestionsForTurn) {
      continue;
    }
    pushToolSegment(segments, tool, live);
  }
  for (const activity of questionActivities) {
    if (consumedActivityIds.has(activity.activity_id)) {
      continue;
    }
    const fp = questionFingerprint(activity.payload);
    if (fp && !seenQuestionFingerprints.has(fp)) {
      seenQuestionFingerprints.add(fp);
      segments.push({
        kind: "user_input_answered",
        id: `activity-${activity.activity_id}`,
        payload: activity.payload,
        timestamp: activity.created_at,
      });
    }
  }
  for (const approval of pendingQuestions) {
    if (!consumedApprovalIds.has(approval.approval_id)) {
      segments.push({
        kind: "user_input_pending",
        id: `pending-${approval.approval_id}`,
        approval,
      });
    }
  }
  const hasAssistantText = segments.some(
    (segment) => segment.kind === "assistant_text",
  );
  if (!hasAssistantText && fallbackText?.trim()) {
    segments.push({
      kind: "assistant_text",
      id: `fallback-text-${turnId}`,
      text: fallbackText,
      isFinal: false,
      timestamp: null,
    });
  }

  if (live) {
    const last = segments[segments.length - 1];
    if (last?.kind === "thinking") {
      last.live = true;
    }
  } else {
    markFinalAssistantSegment(segments);
  }

  return segments;
}

/**
 * Builds ordered renderable segments for a persisted turn, using `turn.items`
 * when present and falling back gracefully to legacy flat fields for older
 * database records.
 */
export function buildPersistedTurnSegments({
  turn,
  activities,
  pendingQuestions,
  subagents,
  t = englishT,
}: {
  turn: Turn;
  activities: Activity[];
  pendingQuestions: Approval[];
  subagents: SubagentSummary[];
  t?: Translate;
}): RenderSegment[] {
  const turnSubagents = subagents.filter(
    (run) => run.parent_turn_id === turn.turn_id,
  );
  const turnPendingQuestions = pendingQuestions.filter(
    (approval) => approval.turn_id === turn.turn_id,
  );

  if (turn.items && turn.items.length > 0) {
    return buildFromItems({
      threadId: turn.thread_id,
      turnId: turn.turn_id,
      items: turn.items,
      tools: turn.tool_calls,
      activities,
      pendingQuestions: turnPendingQuestions,
      subagents: turnSubagents,
      fallbackText: turn.assistant_message,
      live: false,
      t,
    });
  }

  const segments: RenderSegment[] = [];
  const reasoning = turn.reasoning_summary?.trim() ?? "";
  if (reasoning) {
    const parts = reasoning
      .split(/\n{2,}---+\n{2,}/)
      .map((part) => part.trim())
      .filter(Boolean);
    parts.forEach((part, index) => {
      segments.push({
        kind: "thinking",
        id: `legacy-thinking-${turn.turn_id}-${index}`,
        text: part,
        live: false,
        timestamp: turn.started_at ?? turn.created_at,
      });
    });
  }

  for (const run of turnSubagents) {
    const meta = subagentMetaFromTools(
      turn.tool_calls,
      run.parent_tool_call_id,
    );
    segments.push({
      kind: "subagent",
      id: `subagent-${run.subagent_id}`,
      run,
      roleHint: meta.roleHint,
      promptFallback: meta.promptFallback,
    });
  }

  const hasSubagents = turnSubagents.length > 0;
  const hasQuestions =
    turnPendingQuestions.length > 0 ||
    activities.some((activity) => activity.kind === "user_question");
  for (const tool of turn.tool_calls) {
    if (tool.category === "subagent" && hasSubagents) {
      continue;
    }
    if (isQuestionTool(tool) && hasQuestions) {
      continue;
    }
    pushToolSegment(segments, tool, false);
  }

  if (turn.assistant_message?.trim()) {
    segments.push({
      kind: "assistant_text",
      id: `legacy-text-${turn.turn_id}`,
      text: turn.assistant_message,
      isFinal: true,
      timestamp: turn.finished_at ?? turn.started_at,
    });
  }

  for (const activity of activities) {
    if (
      activity.kind === "user_question" &&
      parseQuestionHistory(activity.payload).length > 0
    ) {
      segments.push({
        kind: "user_input_answered",
        id: `activity-${activity.activity_id}`,
        payload: activity.payload,
        timestamp: activity.created_at,
      });
    }
  }

  for (const approval of turnPendingQuestions) {
    segments.push({
      kind: "user_input_pending",
      id: `pending-${approval.approval_id}`,
      approval,
    });
  }

  return segments;
}

/**
 * Builds ordered renderable segments for an actively streaming `TurnHotSnapshot`.
 */
export function buildHotTurnSegments({
  threadId,
  hot,
  activities,
  pendingQuestions,
  subagents,
  t = englishT,
}: {
  threadId: string;
  hot: TurnHotSnapshot;
  activities: Activity[];
  pendingQuestions: Approval[];
  subagents: SubagentSummary[];
  t?: Translate;
}): RenderSegment[] {
  const turnSubagents = subagents.filter(
    (run) => run.parent_turn_id === hot.turn_id,
  );
  const turnPendingQuestions = pendingQuestions.filter(
    (approval) => approval.turn_id === hot.turn_id,
  );

  if (hot.items && hot.items.length > 0) {
    return buildFromItems({
      threadId,
      turnId: hot.turn_id,
      items: hot.items,
      tools: hot.active_tools,
      activities,
      pendingQuestions: turnPendingQuestions,
      subagents: turnSubagents,
      fallbackText: hot.text,
      live: true,
      t,
    });
  }

  const segments: RenderSegment[] = [];
  if (hot.reasoning.trim()) {
    segments.push({
      kind: "thinking",
      id: `live-thinking-${hot.turn_id}`,
      text: hot.reasoning,
      live: true,
      timestamp: null,
    });
  }

  for (const run of turnSubagents) {
    const meta = subagentMetaFromTools(
      hot.active_tools,
      run.parent_tool_call_id,
    );
    segments.push({
      kind: "subagent",
      id: `subagent-${run.subagent_id}`,
      run,
      roleHint: meta.roleHint,
      promptFallback: meta.promptFallback,
    });
  }

  const hasSubagents = turnSubagents.length > 0;
  const hasQuestions =
    turnPendingQuestions.length > 0 ||
    activities.some((activity) => activity.kind === "user_question");
  for (const tool of hot.active_tools) {
    if (tool.category === "subagent" && hasSubagents) {
      continue;
    }
    if (isQuestionTool(tool) && hasQuestions) {
      continue;
    }
    pushToolSegment(segments, tool, true);
  }

  for (const approval of turnPendingQuestions) {
    segments.push({
      kind: "user_input_pending",
      id: `pending-${approval.approval_id}`,
      approval,
    });
  }

  if (hot.text.trim()) {
    segments.push({
      kind: "assistant_text",
      id: `live-text-${hot.turn_id}`,
      text: hot.text,
      isFinal: false,
      timestamp: null,
    });
  }

  for (const activity of activities) {
    if (
      activity.kind === "user_question" &&
      parseQuestionHistory(activity.payload).length > 0
    ) {
      segments.push({
        kind: "user_input_answered",
        id: `activity-${activity.activity_id}`,
        payload: activity.payload,
        timestamp: activity.created_at,
      });
    }
  }

  return segments;
}
