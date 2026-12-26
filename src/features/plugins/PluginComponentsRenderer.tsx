import type { PluginUiTreeNode } from "@braid/protocol-ts";
import { type ReactNode, useId, useState } from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";

export type PluginComponentsRendererProps = {
  nodes: readonly PluginUiTreeNode[];
  /**
   * Invoked when a plugin-declared button fires. `payload` carries the current
   * values of every input node in this rendered tree, keyed by node id.
   */
  onAction?: (
    actionId: string,
    payload?: Record<string, unknown>,
  ) => void | Promise<void>;
  className?: string;
};

function badgeTone(tone: string | null | undefined): BadgeTone {
  switch (tone) {
    case "success":
      return "success";
    case "warning":
      return "warning";
    case "danger":
    case "error":
      return "danger";
    case "info":
    case "accent":
      return "info";
    default:
      return "neutral";
  }
}

function calloutClass(tone: string | null | undefined): string {
  switch (badgeTone(tone)) {
    case "success":
      return "border-success/35 bg-success-surface text-success";
    case "warning":
      return "border-warning/35 bg-warning-surface text-warning";
    case "danger":
      return "border-danger/35 bg-danger-surface text-danger";
    case "info":
      return "border-accent/35 bg-accent/15 text-accent";
    default:
      return "border-border bg-surface-muted text-foreground";
  }
}

type NodeProps = {
  node: PluginUiTreeNode;
  path: string;
  inputValues: Record<string, string>;
  onInputChange: (inputKey: string, value: string) => void;
  onAction?: (
    actionId: string,
    payload?: Record<string, unknown>,
  ) => void | Promise<void>;
  pendingAction: string | null;
  onPendingAction: (actionId: string | null) => void;
  depth: number;
};

const MAX_RENDER_DEPTH = 64;

function renderChildren(
  node: PluginUiTreeNode,
  props: Omit<NodeProps, "node" | "path" | "depth">,
  path: string,
  depth: number,
): ReactNode {
  const children = node.children ?? [];
  if (children.length === 0) {
    return null;
  }
  return children.map((child, index) => (
    <PluginTreeNode
      key={`${path}.${index}`}
      {...props}
      node={child}
      path={`${path}.${index}`}
      depth={depth + 1}
    />
  ));
}

function PluginTreeNode({ node, path, depth, ...shared }: NodeProps) {
  const generatedId = useId();
  const { pendingAction } = shared;
  const children = node.children ?? [];
  const kind = (node.kind ?? "").toLowerCase();
  const text = node.text ?? node.label ?? node.value ?? "";

  if (depth > MAX_RENDER_DEPTH) {
    return null;
  }
  const childProps = { ...shared, depth };
  const renderedChildren = renderChildren(node, childProps, path, depth);

  switch (kind) {
    case "stack":
      return (
        <div className="flex min-w-0 flex-col gap-2">{renderedChildren}</div>
      );
    case "row":
      return (
        <div className="flex min-w-0 flex-row flex-wrap items-center gap-2">
          {renderedChildren}
        </div>
      );
    case "card": {
      const label = node.label ?? node.text;
      return (
        <div className="flex min-w-0 flex-col gap-2 rounded-card border border-border bg-surface-raised p-3">
          {label ? (
            <div className="text-sm font-semibold text-foreground">{label}</div>
          ) : null}
          {renderedChildren}
        </div>
      );
    }
    case "text":
      return (
        <p className="text-sm leading-relaxed text-foreground [overflow-wrap:anywhere]">
          {text}
        </p>
      );
    case "badge":
      return <Badge tone={badgeTone(node.tone)}>{text}</Badge>;
    case "button": {
      const actionId = node.action_id ?? node.id ?? "";
      const pending = pendingAction === actionId && actionId.length > 0;
      const label = node.label ?? node.text ?? node.value ?? "Action";
      const variant =
        badgeTone(node.tone) === "danger"
          ? "danger"
          : badgeTone(node.tone) === "info"
            ? "default"
            : "secondary";
      return (
        <Button
          size="sm"
          variant={variant}
          disabled={actionId.length === 0 || pending}
          aria-busy={pending || undefined}
          onClick={() => {
            if (!actionId || !shared.onAction) {
              return;
            }
            const onAction = shared.onAction;
            shared.onPendingAction(actionId);
            void (async () => {
              try {
                await onAction(actionId, { ...shared.inputValues });
              } finally {
                shared.onPendingAction(null);
              }
            })();
          }}
        >
          {label}
        </Button>
      );
    }
    case "input": {
      const inputKey = node.id ?? node.label ?? path;
      const value = shared.inputValues[inputKey] ?? node.value ?? "";
      return (
        <label
          htmlFor={`plugin-input-${generatedId}`}
          className="flex min-w-0 flex-col gap-1 text-xs text-muted-foreground"
        >
          {node.label ? <span>{node.label}</span> : null}
          <Input
            id={`plugin-input-${generatedId}`}
            aria-label={node.label ?? node.placeholder ?? inputKey}
            placeholder={node.placeholder ?? undefined}
            value={value}
            onChange={(event) =>
              shared.onInputChange(inputKey, event.currentTarget.value)
            }
          />
        </label>
      );
    }
    case "kv":
      return (
        <div className="flex min-w-0 items-start justify-between gap-3 text-xs">
          <span className="shrink-0 text-muted-foreground">
            {node.label ?? ""}
          </span>
          <span className="min-w-0 text-right font-medium text-foreground [overflow-wrap:anywhere]">
            {node.value ?? node.text ?? ""}
          </span>
        </div>
      );
    case "callout":
      return (
        <div
          className={cn(
            "flex min-w-0 flex-col gap-1 rounded-lg border px-3 py-2 text-xs leading-relaxed",
            calloutClass(node.tone),
          )}
        >
          {node.label ? (
            <span className="font-semibold">{node.label}</span>
          ) : null}
          {node.text || node.value ? (
            <span>{node.text ?? node.value}</span>
          ) : null}
          {renderedChildren}
        </div>
      );
    case "code":
      return (
        <pre className="min-w-0 overflow-x-auto rounded-md border border-border bg-surface-muted p-2 font-mono text-xs text-foreground">
          <code>{node.text ?? node.value ?? node.label ?? ""}</code>
        </pre>
      );
    case "list":
      return (
        <ul className="flex min-w-0 list-disc flex-col gap-1 pl-4 text-sm text-foreground marker:text-muted-foreground">
          {children.length > 0 ? (
            children.map((child, index) => (
              <li key={`${path}.${index}`}>
                <PluginTreeNode
                  {...shared}
                  node={child}
                  path={`${path}.${index}`}
                  depth={depth + 1}
                />
              </li>
            ))
          ) : text ? (
            <li>{text}</li>
          ) : null}
        </ul>
      );
    default:
      return children.length > 0 ? (
        <div className="flex min-w-0 flex-col gap-2">{renderedChildren}</div>
      ) : text ? (
        <span>{text}</span>
      ) : null;
  }
}

/**
 * Strict-CSP renderer for `sandboxed-ui` plugin component trees. Every node
 * becomes a native Braid React component over OKLCH theme tokens; no HTML
 * strings, inline scripts or external resources are ever injected.
 */
export function PluginComponentsRenderer({
  nodes,
  onAction,
  className,
}: PluginComponentsRendererProps) {
  const [inputValues, setInputValues] = useState<Record<string, string>>({});
  const [pendingAction, setPendingAction] = useState<string | null>(null);

  return (
    <div className={cn("flex min-w-0 flex-col gap-2", className)}>
      {nodes.map((node, index) => (
        <PluginTreeNode
          key={index}
          node={node}
          path={String(index)}
          depth={0}
          inputValues={inputValues}
          onInputChange={(inputKey, value) =>
            setInputValues((current) => ({ ...current, [inputKey]: value }))
          }
          onAction={onAction}
          pendingAction={pendingAction}
          onPendingAction={setPendingAction}
        />
      ))}
    </div>
  );
}
