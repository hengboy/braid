import type { FollowUpBehavior } from "@braid/client-runtime";
import type {
  DeliveryIntent,
  DispatchMode,
  HostDescriptor,
  InteractionMode,
  PermissionMode,
  Thread,
} from "@braid/protocol-ts";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Select } from "@/components/ui/select";
import { cn } from "@/lib/utils";

export type ComposerDraft = {
  text: string;
  provider: string;
  model: string;
  reasoningEffort: string | null;
  interactionMode: InteractionMode;
  permissionMode: PermissionMode;
  dispatchMode: DispatchMode;
  deliveryIntent: DeliveryIntent;
};

export type ComposerProps = {
  thread: Thread;
  descriptor?: HostDescriptor;
  running: boolean;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
  onSubmit: (draft: ComposerDraft) => void;
};

type Option = { value: string; label: string };

function providerOptions(
  thread: Thread,
  descriptor?: HostDescriptor,
): Option[] {
  const providers = descriptor?.available_providers ?? [];
  if (providers.length === 0) {
    return [{ value: thread.provider, label: thread.provider }];
  }
  return providers.map((provider) => ({
    value: provider.provider_id,
    label: provider.display_name,
  }));
}

function modelOptions(
  thread: Thread,
  descriptor: HostDescriptor | undefined,
  providerId: string,
): Option[] {
  const provider = descriptor?.available_providers.find(
    (candidate) => candidate.provider_id === providerId,
  );
  if (!provider || provider.models.length === 0) {
    return [{ value: thread.model, label: thread.model }];
  }
  return provider.models.map((model) => ({
    value: model.model_id,
    label: model.display_name,
  }));
}

function reasoningOptions(
  thread: Thread,
  descriptor: HostDescriptor | undefined,
  providerId: string,
  modelId: string,
): string[] {
  const model = descriptor?.available_providers
    .find((provider) => provider.provider_id === providerId)
    ?.models.find((candidate) => candidate.model_id === modelId);
  if (model && model.reasoning_efforts.length > 0) {
    return model.reasoning_efforts;
  }
  return thread.reasoning_effort ? [thread.reasoning_effort] : [];
}

/** Whether the selected provider can accept a message into a running turn. */
function canSteer(
  descriptor: HostDescriptor | undefined,
  providerId: string,
): boolean {
  const provider = descriptor?.available_providers.find(
    (candidate) => candidate.provider_id === providerId,
  );
  // An unprobed provider is assumed capable; the host still enforces its own
  // dispatch policy when the message arrives.
  return provider?.capabilities.supports_active_steering ?? true;
}

/**
 * Composer for a thread: provider, model, effort, orthogonal modes and the
 * follow-up behavior used while a turn is running.
 */
export function Composer({
  thread,
  descriptor,
  running,
  followUpBehavior,
  onFollowUpChange,
  onSubmit,
}: ComposerProps) {
  const providers = providerOptions(thread, descriptor);
  const [providerId, setProviderId] = useState(thread.provider);
  const [modelId, setModelId] = useState(thread.model);
  const [reasoning, setReasoning] = useState(thread.reasoning_effort ?? "");
  const [interactionMode, setInteractionMode] = useState<InteractionMode>(
    thread.interaction_mode === "plan" ? "plan" : "normal",
  );
  const [permissionMode, setPermissionMode] = useState<PermissionMode>(
    thread.permission_mode === "full_access" ? "full_access" : "supervised",
  );
  const [text, setText] = useState("");

  const models = modelOptions(thread, descriptor, providerId);
  const efforts = reasoningOptions(thread, descriptor, providerId, modelId);
  const plan = interactionMode === "plan";
  const fullAccess = permissionMode === "full_access";

  const changeProvider = (nextProvider: string) => {
    setProviderId(nextProvider);
    const nextModel = modelOptions(thread, descriptor, nextProvider)[0];
    if (nextModel) {
      setModelId(nextModel.value);
    }
    setReasoning("");
  };

  const send = (shortcut: boolean) => {
    const message = text.trim();
    if (!message) {
      return;
    }
    // The shortcut inverts the configured behavior for this one submission,
    // so a steering default can still queue a single message.
    const behavior: FollowUpBehavior = shortcut
      ? followUpBehavior === "steer"
        ? "queue"
        : "steer"
      : followUpBehavior;
    const queueDispatch =
      running && (behavior === "queue" || !canSteer(descriptor, providerId));
    const dispatchMode: DispatchMode = running
      ? queueDispatch
        ? "queue_after_active"
        : "steer_active"
      : "start_immediately";
    const deliveryIntent: DeliveryIntent =
      running && queueDispatch ? "explicit" : "auto";
    onSubmit({
      text: message,
      provider: providerId,
      model: modelId,
      reasoningEffort: reasoning === "" ? null : reasoning,
      interactionMode,
      permissionMode,
      dispatchMode,
      deliveryIntent,
    });
    setText("");
  };

  const submitLabel = running
    ? followUpBehavior === "queue"
      ? "Queue"
      : "Steer"
    : "Send";

  return (
    <form
      className="flex flex-col gap-2 border-t border-border bg-surface p-3"
      onSubmit={(event) => {
        event.preventDefault();
        send(false);
      }}
    >
      <div className="flex flex-wrap items-center gap-2">
        <label className="sr-only" htmlFor="composer-provider">
          Provider
        </label>
        <Select
          id="composer-provider"
          value={providerId}
          onChange={(event) => changeProvider(event.target.value)}
        >
          {providers.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </Select>

        <label className="sr-only" htmlFor="composer-model">
          Model
        </label>
        <Select
          id="composer-model"
          value={modelId}
          onChange={(event) => {
            setModelId(event.target.value);
            setReasoning("");
          }}
        >
          {models.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </Select>

        <label className="sr-only" htmlFor="composer-reasoning">
          Reasoning
        </label>
        <Select
          id="composer-reasoning"
          value={reasoning}
          onChange={(event) => setReasoning(event.target.value)}
        >
          {efforts.length === 0 ? <option value="">Default</option> : null}
          {efforts.map((effort) => (
            <option key={effort} value={effort}>
              {effort}
            </option>
          ))}
        </Select>

        <div className="flex items-center gap-1 text-xs text-foreground">
          <Checkbox
            aria-label="Plan mode"
            checked={plan}
            onCheckedChange={(checked) =>
              setInteractionMode(checked ? "plan" : "normal")
            }
          />
          <span>Plan mode</span>
        </div>
        <div className="flex items-center gap-1 text-xs text-foreground">
          <Checkbox
            aria-label="Full access"
            checked={fullAccess}
            onCheckedChange={(checked) =>
              setPermissionMode(checked ? "full_access" : "supervised")
            }
          />
          <span>Full access</span>
        </div>

        <div className="ml-auto flex items-center gap-1 text-xs text-muted-foreground">
          <span>Follow-up</span>
          <Button
            variant="outline"
            size="sm"
            aria-pressed={followUpBehavior === "queue"}
            title="Toggle between steering a running turn and queuing the message. Ctrl/Cmd+Enter inverts for one submission."
            onClick={() =>
              onFollowUpChange(followUpBehavior === "steer" ? "queue" : "steer")
            }
          >
            {followUpBehavior === "steer" ? "Queue" : "Steer"}
          </Button>
        </div>
      </div>

      <div className="flex items-end gap-2">
        <textarea
          className={cn(
            "min-h-16 flex-1 resize-y rounded-md border border-border bg-surface px-2 py-1 text-sm text-foreground",
            "placeholder:text-muted-foreground",
            "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
          )}
          placeholder="Message the agent"
          value={text}
          aria-label="Message"
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter") {
              return;
            }
            if (event.ctrlKey || event.metaKey) {
              event.preventDefault();
              send(true);
              return;
            }
            if (!event.shiftKey) {
              event.preventDefault();
              send(false);
            }
          }}
        />
        <Button type="submit">{submitLabel}</Button>
      </div>
    </form>
  );
}
