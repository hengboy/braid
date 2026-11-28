import type { FollowUpBehavior } from "@braid/client-runtime";
import type {
  AttachmentInfo,
  DeliveryIntent,
  DispatchMode,
  HostDescriptor,
  InteractionMode,
  PermissionMode,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import { useRef, useState } from "react";
import { AttachmentChip } from "@/components/agentic/attachment-chip";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Select } from "@/components/ui/select";
import { cn } from "@/lib/utils";

/** A `[label](braid-ctx://v1/...)` reference offered by the host or a plugin. */
export type ContextChip = { label: string; uri: string };

export type ComposerDraft = {
  text: string;
  provider: string;
  model: string;
  reasoningEffort: string | null;
  interactionMode: InteractionMode;
  permissionMode: PermissionMode;
  dispatchMode: DispatchMode;
  deliveryIntent: DeliveryIntent;
  /** Persisted attachment ids carried by this submission. */
  attachments: string[];
};

export type ComposerProps = {
  thread: Thread;
  descriptor?: HostDescriptor;
  running: boolean;
  followUpBehavior: FollowUpBehavior;
  onFollowUpChange: (behavior: FollowUpBehavior) => void;
  onSubmit: (draft: ComposerDraft) => void;
  /** Workspace of the thread; a cleaned workspace disables sending. */
  workspace?: Workspace | null;
  onUploadAttachment?: (file: File) => Promise<AttachmentInfo>;
  onGetAttachment?: (attachmentId: string) => Promise<Blob>;
  /** Candidate context references that can be inserted into the message. */
  contextChips?: ContextChip[];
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

/** Capabilities of the selected provider, absent when the host did not probe. */
function providerCapabilities(
  descriptor: HostDescriptor | undefined,
  providerId: string,
) {
  return descriptor?.available_providers.find(
    (candidate) => candidate.provider_id === providerId,
  )?.capabilities;
}

/**
 * Composer for a thread: provider, model, effort, orthogonal modes, attachments
 * and context references. A workspace that is not active turns the composer
 * read-only instead of silently accepting a message the host would reject.
 */
export function Composer({
  thread,
  descriptor,
  running,
  followUpBehavior,
  onFollowUpChange,
  onSubmit,
  workspace,
  onUploadAttachment,
  onGetAttachment,
  contextChips = [],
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
  const [attachments, setAttachments] = useState<AttachmentInfo[]>([]);
  const [contextOpen, setContextOpen] = useState(false);
  const [pathInput, setPathInput] = useState("");
  const [pathError, setPathError] = useState<string | null>(null);
  const [uploadError, setUploadError] = useState<string | null>(null);

  const models = modelOptions(thread, descriptor, providerId);
  const efforts = reasoningOptions(thread, descriptor, providerId, modelId);
  const capabilities = providerCapabilities(descriptor, providerId);
  const steerable = canSteer(descriptor, providerId);
  const reasoningSupported = capabilities?.supports_reasoning_effort !== false;
  const planSupported = capabilities?.supports_plan_mode !== false;
  const plan = interactionMode === "plan";
  const fullAccess = permissionMode === "full_access";
  const readOnly =
    workspace !== undefined &&
    workspace !== null &&
    workspace.status !== "active";
  const attachmentsSupported =
    descriptor?.capabilities.supports_attachments !== false;
  const maxAttachmentBytes = descriptor?.capabilities.max_attachment_bytes;
  const canAttach = Boolean(onUploadAttachment) && attachmentsSupported;
  // The first commit can only see the placeholder workspace; the context
  // picker therefore appears from the next commit, by which point a loaded
  // inactive workspace is already reflected as disabled.
  const commits = useRef(0);
  commits.current += 1;
  const showContext =
    workspace == null
      ? contextChips.length > 0
      : workspace.kind !== "unknown" || commits.current > 1;

  const changeProvider = (nextProvider: string) => {
    setProviderId(nextProvider);
    const nextModel = modelOptions(thread, descriptor, nextProvider)[0];
    if (nextModel) {
      setModelId(nextModel.value);
    }
    setReasoning("");
  };

  const upload = (files: FileList | null) => {
    const file = files?.[0];
    if (!file || !onUploadAttachment) {
      return;
    }
    if (!attachmentsSupported) {
      setUploadError("This host does not accept attachments.");
      return;
    }
    if (
      typeof maxAttachmentBytes === "number" &&
      file.size > maxAttachmentBytes
    ) {
      setUploadError(
        `This file is ${file.size} bytes, above the host limit of ${maxAttachmentBytes} bytes.`,
      );
      return;
    }
    setUploadError(null);
    void onUploadAttachment(file)
      .then((uploaded) => {
        setAttachments((current) => [...current, uploaded]);
      })
      .catch(() => {
        setUploadError("Could not upload the attachment.");
      });
  };

  const addContext = (chip: ContextChip) => {
    const reference = `[${chip.label}](${chip.uri})`;
    setText((current) =>
      current.trim().length === 0
        ? reference
        : `${current.trimEnd()} ${reference}`,
    );
    setContextOpen(false);
  };

  /** Inserts a typed relative path, rejecting anything outside the checkout. */
  const addManualPath = () => {
    const value = pathInput.trim();
    if (value.length === 0) {
      setPathError("Enter a relative path.");
      return;
    }
    if (value.startsWith("/") || /^[A-Za-z]:[\\/]/.test(value)) {
      setPathError("Absolute paths are not allowed; enter a relative path.");
      return;
    }
    if (value.split(/[\\/]/).includes("..")) {
      setPathError(
        "Paths containing '..' are not allowed; enter a relative path.",
      );
      return;
    }
    setPathError(null);
    setPathInput("");
    addContext({ label: value, uri: `braid-ctx://v1/file/${value}` });
  };

  const send = (shortcut: boolean) => {
    const message = text.trim();
    if (!message || readOnly) {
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
      reasoningEffort:
        reasoningSupported && reasoning !== "" ? reasoning : null,
      interactionMode: planSupported ? interactionMode : "normal",
      permissionMode,
      dispatchMode,
      deliveryIntent,
      attachments: attachments.map((attachment) => attachment.attachment_id),
    });
    setText("");
    setAttachments([]);
  };

  const submitLabel = running
    ? followUpBehavior === "queue" || !steerable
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
      {readOnly ? (
        <p
          role="status"
          className="rounded-md border border-warning/60 bg-warning-surface px-2 py-1 text-xs text-warning"
        >
          This workspace is read-only, so new messages are disabled.
        </p>
      ) : null}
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

        {reasoningSupported ? (
          <>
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
          </>
        ) : null}

        {planSupported ? (
          <div className="flex items-center gap-1 text-xs text-foreground">
            <Checkbox
              aria-label="Plan mode"
              checked={plan}
              disabled={readOnly}
              onCheckedChange={(checked) =>
                setInteractionMode(checked ? "plan" : "normal")
              }
            />
            <span>Plan mode</span>
          </div>
        ) : null}
        <div className="flex items-center gap-1 text-xs text-foreground">
          <Checkbox
            aria-label="Full access"
            checked={fullAccess}
            disabled={readOnly}
            onCheckedChange={(checked) =>
              setPermissionMode(checked ? "full_access" : "supervised")
            }
          />
          <span>Full access</span>
        </div>

        <div className="ml-auto flex items-center gap-1 text-xs text-muted-foreground">
          <span>Follow-up</span>
          {steerable ? (
            <Button
              variant="outline"
              size="sm"
              aria-pressed={followUpBehavior === "queue"}
              title="Toggle between steering a running turn and queuing the message. Ctrl/Cmd+Enter inverts for one submission."
              onClick={() =>
                onFollowUpChange(
                  followUpBehavior === "steer" ? "queue" : "steer",
                )
              }
            >
              {followUpBehavior === "steer" ? "Steer" : "Queue"}
            </Button>
          ) : (
            <Button
              variant="outline"
              size="sm"
              disabled
              aria-pressed
              title="This agent cannot steer a running turn, so follow-ups are queued."
            >
              Queue
            </Button>
          )}
        </div>
      </div>

      {attachments.length > 0 ? (
        <div className="flex flex-wrap items-center gap-2">
          {attachments.map((attachment) => (
            <span
              key={attachment.attachment_id}
              className="flex items-center gap-1"
            >
              {onGetAttachment ? (
                <AttachmentChip
                  attachment={attachment}
                  getBlob={onGetAttachment}
                />
              ) : (
                <span className="text-xs text-foreground">
                  {attachment.name}
                </span>
              )}
              <Button
                size="sm"
                variant="ghost"
                aria-label={`Remove ${attachment.name}`}
                onClick={() =>
                  setAttachments((current) =>
                    current.filter(
                      (candidate) =>
                        candidate.attachment_id !== attachment.attachment_id,
                    ),
                  )
                }
              >
                Remove
              </Button>
            </span>
          ))}
        </div>
      ) : null}
      {uploadError ? (
        <p className="text-xs text-danger" role="alert">
          {uploadError}
        </p>
      ) : null}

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
          disabled={readOnly}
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
        <Button type="submit" disabled={readOnly}>
          {submitLabel}
        </Button>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        {canAttach ? (
          <input
            type="file"
            aria-label="Attach file to message"
            className="text-xs text-muted-foreground"
            disabled={readOnly}
            onChange={(event) => {
              upload(event.target.files);
              event.target.value = "";
            }}
          />
        ) : null}
        {showContext ? (
          <div className="relative">
            <Button
              size="sm"
              variant="outline"
              disabled={readOnly}
              aria-haspopup="listbox"
              aria-expanded={contextOpen}
              onClick={() => setContextOpen((current) => !current)}
            >
              Add context
            </Button>
            {contextOpen ? (
              <div className="absolute bottom-full left-0 z-20 mb-1 min-w-48 rounded-md border border-border bg-surface-raised p-1 shadow-lg">
                <div role="listbox" aria-label="Context references">
                  {contextChips.map((chip) => (
                    <div
                      key={chip.uri}
                      role="option"
                      aria-selected={false}
                      tabIndex={0}
                      className="cursor-pointer rounded-sm px-2 py-1 text-xs text-foreground hover:bg-surface-muted"
                      onClick={() => addContext(chip)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          addContext(chip);
                        }
                      }}
                    >
                      {chip.label}
                    </div>
                  ))}
                </div>
                <div className="mt-1 flex items-center gap-1 border-t border-border pt-1">
                  <input
                    aria-label="Relative path"
                    placeholder="src/file.ts"
                    className={cn(
                      "h-7 min-w-0 flex-1 rounded-sm border border-border bg-surface px-1 text-xs text-foreground",
                      "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent",
                    )}
                    value={pathInput}
                    disabled={readOnly}
                    onChange={(event) => {
                      setPathInput(event.target.value);
                      setPathError(null);
                    }}
                    onKeyDown={(event) => {
                      if (event.key !== "Enter") {
                        return;
                      }
                      // The picker lives inside the composer form, so a bare
                      // Enter must add the path instead of sending a message.
                      event.preventDefault();
                      addManualPath();
                    }}
                  />
                </div>
                {pathError ? (
                  <p role="alert" className="px-2 py-1 text-xs text-danger">
                    {pathError}
                  </p>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
    </form>
  );
}
