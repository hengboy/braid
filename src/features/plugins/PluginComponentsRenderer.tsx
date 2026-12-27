import type { PluginUiConfirmSpec, PluginUiTreeNode } from "@braid/protocol-ts";
import { ChevronDown, ChevronRight } from "lucide-react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from "react";
import { Badge, type BadgeTone } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { getPluginSectionIcon } from "./plugin-icons";

export type PluginComponentsRendererProps = {
  nodes: readonly PluginUiTreeNode[];
  /**
   * Invoked when a plugin-declared button or action row fires. `payload`
   * carries the current values of every field in this rendered tree, keyed by
   * field id for buttons, or `{ field_id, value, form_values }` for field
   * change actions.
   */
  onAction?: (
    actionId: string,
    payload?: Record<string, unknown>,
  ) => void | Promise<void>;
  className?: string;
};

type FormValue = string | boolean;
type FormValues = Record<string, FormValue>;

type FieldChangeOptions = {
  /** Immediate controls fire now; text inputs debounce by 250 ms. */
  immediate: boolean;
  actionId?: string | null;
};

type OnFieldChange = (
  fieldKey: string,
  value: FormValue,
  options: FieldChangeOptions,
) => void;

type SharedNodeProps = {
  formValues: FormValues;
  onFieldChange: OnFieldChange;
  onAction?: (
    actionId: string,
    payload?: Record<string, unknown>,
  ) => void | Promise<void>;
  pendingAction: string | null;
  onPendingAction: (actionId: string | null) => void;
};

type NodeProps = SharedNodeProps & {
  node: PluginUiTreeNode;
  path: string;
  depth: number;
};

type NodeViewProps = {
  node: PluginUiTreeNode;
  path: string;
  depth: number;
  shared: SharedNodeProps;
};

const MAX_RENDER_DEPTH = 64;
const TEXT_DEBOUNCE_MS = 250;
const CUSTOM_OPTION_VALUE = "__plugin_custom_option__";

const GRID_COLUMN_CLASSES: Record<number, string> = {
  1: "grid-cols-1",
  2: "grid-cols-1 sm:grid-cols-2",
  3: "grid-cols-1 min-[761px]:grid-cols-2 min-[1001px]:grid-cols-3",
  4: "grid-cols-1 sm:grid-cols-2 lg:grid-cols-4",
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

function fieldKeyFor(node: PluginUiTreeNode, path: string): string {
  return node.id ?? node.label ?? path;
}

function initialFieldValue(node: PluginUiTreeNode): FormValue | undefined {
  switch ((node.kind ?? "").toLowerCase()) {
    case "input":
    case "textarea":
      return node.value ?? "";
    case "select":
    case "tabs":
      return node.value ?? node.options?.[0]?.value ?? "";
    case "switch":
    case "checkbox":
      return node.checked === true;
    default:
      return undefined;
  }
}

function collectInitialFormValues(
  nodes: readonly PluginUiTreeNode[],
): FormValues {
  const values: FormValues = {};
  const visit = (list: readonly PluginUiTreeNode[], prefix: string) => {
    list.forEach((node, index) => {
      const path = prefix.length > 0 ? `${prefix}.${index}` : String(index);
      const initial = initialFieldValue(node);
      if (initial !== undefined) {
        values[fieldKeyFor(node, path)] = initial;
      }
      const children = node.children ?? [];
      if (children.length > 0) {
        visit(children, path);
      }
    });
  };
  visit(nodes, "");
  return values;
}

function stringValue(
  formValues: FormValues,
  fieldKey: string,
  fallback?: string | null,
): string {
  const current = formValues[fieldKey];
  return typeof current === "string" ? current : (fallback ?? "");
}

function booleanValue(
  formValues: FormValues,
  fieldKey: string,
  fallback?: boolean | null,
): boolean {
  const current = formValues[fieldKey];
  return typeof current === "boolean" ? current : fallback === true;
}

function normalizeInputType(
  raw: string | null | undefined,
): "text" | "number" | "password" | "search" {
  switch ((raw ?? "").toLowerCase()) {
    case "number":
      return "number";
    case "password":
      return "password";
    case "search":
      return "search";
    default:
      return "text";
  }
}

function clampColumns(value: number | null | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return 1;
  }
  return Math.min(4, Math.max(1, Math.floor(value)));
}

function FieldError({ message }: { message?: string | null }) {
  if (!message) {
    return null;
  }
  return (
    <p role="alert" className="text-xs text-danger">
      {message}
    </p>
  );
}

function renderChildren(
  node: PluginUiTreeNode,
  shared: SharedNodeProps,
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
      {...shared}
      node={child}
      path={`${path}.${index}`}
      depth={depth + 1}
    />
  ));
}

function SectionNode({
  node,
  path,
  depth,
  shared,
}: {
  node: PluginUiTreeNode;
  path: string;
  depth: number;
  shared: SharedNodeProps;
}) {
  const [collapsed, setCollapsed] = useState(
    node.collapsible === true && node.collapsed === true,
  );
  const collapsible = node.collapsible === true;
  const label = node.label ?? node.text ?? "";
  const children =
    collapsible && collapsed ? null : renderChildren(node, shared, path, depth);
  return (
    <section className="flex min-w-0 flex-col gap-2">
      <div className="flex min-w-0 flex-col gap-0.5">
        {collapsible ? (
          <button
            type="button"
            aria-expanded={!collapsed}
            onClick={() => setCollapsed((current) => !current)}
            className="flex min-w-0 cursor-pointer items-center gap-1 text-left text-sm font-semibold text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
          >
            {collapsed ? (
              <ChevronRight
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
            ) : (
              <ChevronDown
                aria-hidden="true"
                className="size-3.5 shrink-0 text-muted-foreground"
              />
            )}
            <span className="min-w-0 truncate">{label || "Section"}</span>
          </button>
        ) : label ? (
          <div className="text-sm font-semibold text-foreground">{label}</div>
        ) : null}
        {node.description ? (
          <p className="text-xs leading-relaxed text-muted-foreground">
            {node.description}
          </p>
        ) : null}
      </div>
      {children}
    </section>
  );
}

function TabsNode({ node, path, shared, depth }: NodeViewProps) {
  const fieldKey = fieldKeyFor(node, path);
  const options = node.options ?? [];
  const selected = stringValue(
    shared.formValues,
    fieldKey,
    node.value ?? options[0]?.value ?? "",
  );
  const children = (node.children ?? []).map((child, index) => {
    const panelValue = child.value?.trim();
    if (panelValue && panelValue !== selected) {
      return null;
    }
    return (
      <PluginTreeNode
        key={`${path}.${index}`}
        {...shared}
        node={child}
        path={`${path}.${index}`}
        depth={depth + 1}
      />
    );
  });
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div
        role="tablist"
        aria-label={node.label ?? "Tabs"}
        className="flex min-w-0 flex-wrap items-center gap-1"
      >
        {options.map((option) => {
          const active = selected === option.value;
          return (
            <button
              key={option.value}
              type="button"
              role="tab"
              aria-selected={active}
              title={option.description ?? undefined}
              onClick={() => {
                if (active) {
                  return;
                }
                shared.onFieldChange(fieldKey, option.value, {
                  immediate: true,
                  actionId: node.on_change_action_id,
                });
              }}
              className={cn(
                "cursor-pointer rounded-md border px-2.5 py-1 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                active
                  ? "border-accent/50 bg-accent/15 text-accent"
                  : "border-border bg-surface-raised text-muted-foreground hover:border-border-strong hover:text-foreground",
              )}
            >
              {option.label}
            </button>
          );
        })}
      </div>
      {children}
    </div>
  );
}

function SelectNode({ node, path, shared }: NodeViewProps) {
  const generatedId = useId();
  const fieldKey = fieldKeyFor(node, path);
  const options = node.options ?? [];
  const value = stringValue(
    shared.formValues,
    fieldKey,
    node.value ?? options[0]?.value ?? "",
  );
  const matchesOption = options.some((option) => option.value === value);
  const allowCustom = node.allow_custom === true;
  const [customSelected, setCustomSelected] = useState(
    allowCustom && value !== "" && !matchesOption,
  );
  useEffect(() => {
    if (allowCustom && matchesOption) {
      setCustomSelected(false);
    }
  }, [allowCustom, matchesOption]);
  const selectId = `plugin-select-${generatedId}`;
  const customId = `plugin-select-custom-${generatedId}`;
  const label = node.label ?? fieldKey;
  const selectValue = customSelected
    ? CUSTOM_OPTION_VALUE
    : matchesOption
      ? value
      : "";
  return (
    <div className="flex min-w-0 flex-col gap-1 text-xs text-muted-foreground">
      {node.label ? (
        <label htmlFor={selectId} className="text-xs text-muted-foreground">
          {node.label}
        </label>
      ) : null}
      <select
        id={selectId}
        aria-label={label}
        value={selectValue}
        disabled={node.disabled === true}
        required={node.required === true && !customSelected}
        aria-invalid={node.error ? true : undefined}
        onChange={(event) => {
          const next = event.currentTarget.value;
          if (allowCustom && next === CUSTOM_OPTION_VALUE) {
            setCustomSelected(true);
            shared.onFieldChange(fieldKey, "", {
              immediate: true,
              actionId: null,
            });
            return;
          }
          setCustomSelected(false);
          shared.onFieldChange(fieldKey, next, {
            immediate: true,
            actionId: node.on_change_action_id,
          });
        }}
        className="h-9 w-full cursor-pointer rounded-md border border-border bg-surface-raised px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
      >
        {!matchesOption && !customSelected ? (
          <option value="" disabled>
            {node.placeholder ?? "Select…"}
          </option>
        ) : null}
        {options.map((option) => (
          <option
            key={option.value}
            value={option.value}
            title={option.description ?? undefined}
          >
            {option.label}
          </option>
        ))}
        {allowCustom ? (
          <option value={CUSTOM_OPTION_VALUE}>Custom</option>
        ) : null}
      </select>
      {allowCustom && customSelected ? (
        <Input
          id={customId}
          aria-label={label}
          placeholder={node.custom_placeholder ?? undefined}
          value={value}
          disabled={node.disabled === true}
          required={node.required === true}
          aria-invalid={node.error ? true : undefined}
          onChange={(event) =>
            shared.onFieldChange(fieldKey, event.currentTarget.value, {
              immediate: false,
              actionId: node.on_change_action_id,
            })
          }
        />
      ) : null}
      <FieldError message={node.error} />
    </div>
  );
}

function InputNode({ node, path, shared }: NodeViewProps) {
  const generatedId = useId();
  const fieldKey = fieldKeyFor(node, path);
  const value = stringValue(shared.formValues, fieldKey, node.value);
  const inputType = normalizeInputType(node.input_type);
  const suggestions = node.suggestions ?? [];
  const listId =
    suggestions.length > 0 ? `plugin-suggestions-${generatedId}` : undefined;
  const inputId = `plugin-input-${generatedId}`;
  const numeric = inputType === "number";
  return (
    <div className="flex min-w-0 flex-col gap-1 text-xs text-muted-foreground">
      {node.label ? (
        <label htmlFor={inputId} className="text-xs text-muted-foreground">
          {node.label}
        </label>
      ) : null}
      <Input
        id={inputId}
        type={inputType}
        aria-label={node.label ?? node.placeholder ?? fieldKey}
        aria-invalid={node.error ? true : undefined}
        placeholder={node.placeholder ?? undefined}
        value={value}
        min={numeric ? (node.min ?? undefined) : undefined}
        max={numeric ? (node.max ?? undefined) : undefined}
        step={numeric ? (node.step ?? undefined) : undefined}
        disabled={node.disabled === true}
        required={node.required === true}
        list={listId}
        onChange={(event) =>
          shared.onFieldChange(fieldKey, event.currentTarget.value, {
            immediate: false,
            actionId: node.on_change_action_id,
          })
        }
      />
      {listId ? (
        <datalist id={listId}>
          {suggestions.map((suggestion, index) => (
            <option key={`${index}:${suggestion}`} value={suggestion} />
          ))}
        </datalist>
      ) : null}
      <FieldError message={node.error} />
    </div>
  );
}

function TextareaNode({ node, path, shared }: NodeViewProps) {
  const generatedId = useId();
  const fieldKey = fieldKeyFor(node, path);
  const value = stringValue(shared.formValues, fieldKey, node.value);
  const textareaId = `plugin-textarea-${generatedId}`;
  const rows =
    typeof node.rows === "number" && Number.isFinite(node.rows)
      ? Math.max(1, Math.floor(node.rows))
      : undefined;
  return (
    <div className="flex min-w-0 flex-col gap-1 text-xs text-muted-foreground">
      {node.label ? (
        <label htmlFor={textareaId} className="text-xs text-muted-foreground">
          {node.label}
        </label>
      ) : null}
      <textarea
        id={textareaId}
        aria-label={node.label ?? node.placeholder ?? fieldKey}
        aria-invalid={node.error ? true : undefined}
        placeholder={node.placeholder ?? undefined}
        value={value}
        rows={rows}
        disabled={node.disabled === true}
        required={node.required === true}
        onChange={(event) =>
          shared.onFieldChange(fieldKey, event.currentTarget.value, {
            immediate: false,
            actionId: node.on_change_action_id,
          })
        }
        className={cn(
          "w-full resize-y rounded-md border border-border bg-surface-raised px-2 py-1.5 text-sm text-foreground transition-colors",
          "placeholder:text-muted-foreground/70 hover:border-border-strong",
          "focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
          "aria-invalid:border-danger aria-invalid:focus-visible:outline-danger",
          "disabled:cursor-not-allowed disabled:opacity-45",
          node.monospace === true && "font-mono",
        )}
      />
      <FieldError message={node.error} />
    </div>
  );
}

function SwitchNode({ node, path, shared }: NodeViewProps) {
  const generatedId = useId();
  const fieldKey = fieldKeyFor(node, path);
  const checked = booleanValue(shared.formValues, fieldKey, node.checked);
  const label = node.label ?? fieldKey;
  const labelId = `plugin-switch-label-${generatedId}`;
  const descriptionId = node.description
    ? `plugin-switch-description-${generatedId}`
    : undefined;
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <div className="flex min-w-0 items-start justify-between gap-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <span id={labelId} className="text-xs font-medium text-foreground">
            {label}
          </span>
          {node.description ? (
            <span id={descriptionId} className="text-xs text-muted-foreground">
              {node.description}
            </span>
          ) : null}
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={checked}
          aria-labelledby={labelId}
          aria-describedby={descriptionId}
          disabled={node.disabled === true}
          onClick={() =>
            shared.onFieldChange(fieldKey, !checked, {
              immediate: true,
              actionId: node.on_change_action_id,
            })
          }
          className={cn(
            "relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full border transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45",
            checked
              ? "border-accent bg-accent"
              : "border-border-strong bg-surface-muted",
          )}
        >
          <span
            aria-hidden="true"
            className={cn(
              "inline-block size-3.5 rounded-full bg-surface-raised shadow-sm transition-transform",
              checked ? "translate-x-4" : "translate-x-0.5",
            )}
          />
        </button>
      </div>
      <FieldError message={node.error} />
    </div>
  );
}

function CheckboxNode({ node, path, shared }: NodeViewProps) {
  const fieldKey = fieldKeyFor(node, path);
  const checked = booleanValue(shared.formValues, fieldKey, node.checked);
  const label = node.label ?? fieldKey;
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <label className="flex min-w-0 cursor-pointer items-center gap-2 text-xs text-foreground">
        <input
          type="checkbox"
          checked={checked}
          disabled={node.disabled === true}
          onChange={(event) =>
            shared.onFieldChange(fieldKey, event.currentTarget.checked, {
              immediate: true,
              actionId: node.on_change_action_id,
            })
          }
          className="size-3.5 shrink-0 cursor-pointer accent-accent disabled:cursor-not-allowed disabled:opacity-45"
        />
        <span>{label}</span>
      </label>
      {node.description ? (
        <span className="pl-5 text-xs text-muted-foreground">
          {node.description}
        </span>
      ) : null}
      <FieldError message={node.error} />
    </div>
  );
}

function ButtonVariantForTone(
  tone: string | null | undefined,
): "danger" | "default" | "secondary" {
  const resolved = badgeTone(tone);
  return resolved === "danger"
    ? "danger"
    : resolved === "info"
      ? "default"
      : "secondary";
}

function ButtonNode({ node, shared }: NodeViewProps) {
  const [confirmOpen, setConfirmOpen] = useState(false);
  const actionId = node.action_id ?? node.id ?? "";
  const pending = shared.pendingAction === actionId && actionId.length > 0;
  const label = node.label ?? node.text ?? node.value ?? "Action";
  const variant = ButtonVariantForTone(node.tone);
  const Icon = node.icon ? getPluginSectionIcon(node.icon) : null;
  const disabled = actionId.length === 0 || pending || node.disabled === true;
  const confirm: PluginUiConfirmSpec | null = node.confirm ?? null;

  const run = () => {
    if (!actionId || !shared.onAction) {
      return;
    }
    const onAction = shared.onAction;
    shared.onPendingAction(actionId);
    void (async () => {
      try {
        await onAction(actionId, { ...shared.formValues });
      } finally {
        shared.onPendingAction(null);
      }
    })();
  };

  return (
    <>
      <Button
        size="sm"
        variant={variant}
        disabled={disabled}
        aria-busy={pending || undefined}
        onClick={() => {
          if (disabled) {
            return;
          }
          if (confirm) {
            setConfirmOpen(true);
            return;
          }
          run();
        }}
      >
        {Icon ? (
          <span data-plugin-icon={node.icon} className="inline-flex">
            <Icon aria-hidden="true" className="size-3.5" />
          </span>
        ) : null}
        {label}
      </Button>
      {confirm ? (
        <Dialog
          open={confirmOpen}
          onOpenChange={(open) => {
            if (!open) {
              setConfirmOpen(false);
            }
          }}
          title={confirm.title?.trim() || label}
          description={confirm.message?.trim() || undefined}
        >
          <div className="flex justify-end gap-2">
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setConfirmOpen(false)}
            >
              {confirm.cancel_label?.trim() || "Cancel"}
            </Button>
            <Button
              size="sm"
              variant={variant === "danger" ? "danger" : "default"}
              onClick={() => {
                setConfirmOpen(false);
                run();
              }}
            >
              {confirm.confirm_label?.trim() || "Confirm"}
            </Button>
          </div>
        </Dialog>
      ) : null}
    </>
  );
}

function TableNode({ node, shared }: NodeViewProps) {
  const columns = node.table_columns ?? [];
  const rows = node.table_rows ?? [];
  return (
    <div className="min-w-0 overflow-x-auto rounded-card border border-border">
      <table className="w-full border-collapse text-left text-xs">
        {node.label ? (
          <caption className="border-b border-border px-2.5 py-2 text-left text-xs font-semibold text-foreground">
            {node.label}
          </caption>
        ) : null}
        <thead>
          <tr>
            {columns.map((column) => (
              <th
                key={column.key}
                scope="col"
                className="border-b border-border bg-surface-muted/50 px-2.5 py-1.5 font-medium text-muted-foreground"
              >
                {column.label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, rowIndex) => {
            const actionId = row.action_id?.trim() ?? "";
            const interactive = actionId.length > 0 && Boolean(shared.onAction);
            const fire = () => {
              if (!interactive || !shared.onAction) {
                return;
              }
              void Promise.resolve(
                shared.onAction(actionId, { ...shared.formValues }),
              ).catch(() => undefined);
            };
            return (
              <tr
                key={rowIndex}
                onClick={interactive ? fire : undefined}
                onKeyDown={
                  interactive
                    ? (event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          fire();
                        }
                      }
                    : undefined
                }
                tabIndex={interactive ? 0 : undefined}
                className={cn(
                  "border-b border-border last:border-b-0",
                  interactive &&
                    "cursor-pointer transition-colors hover:bg-surface-muted focus-visible:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-focus",
                )}
              >
                {row.cells.map((cell, cellIndex) => (
                  <td
                    key={cellIndex}
                    className="px-2.5 py-1.5 text-foreground [overflow-wrap:anywhere]"
                  >
                    {cell}
                  </td>
                ))}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function PluginTreeNode({ node, path, depth, ...shared }: NodeProps) {
  const children = node.children ?? [];
  const kind = (node.kind ?? "").toLowerCase();
  const text = node.text ?? node.label ?? node.value ?? "";

  if (depth > MAX_RENDER_DEPTH) {
    return null;
  }
  const nodeShared: SharedNodeProps = shared;
  const renderedChildren = renderChildren(node, nodeShared, path, depth);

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
      const actionId = node.action_id?.trim() ?? "";
      const pending = shared.pendingAction === actionId && actionId.length > 0;
      const interactive = actionId.length > 0 && Boolean(shared.onAction);
      const disabled = pending || node.disabled === true;
      const fire = () => {
        if (!interactive || disabled || !shared.onAction) {
          return;
        }
        const onAction = shared.onAction;
        shared.onPendingAction(actionId);
        void (async () => {
          try {
            await onAction(actionId, { ...shared.formValues });
          } finally {
            shared.onPendingAction(null);
          }
        })();
      };
      if (interactive) {
        return (
          <button
            type="button"
            aria-label={label ?? node.id ?? undefined}
            aria-busy={pending || undefined}
            aria-disabled={disabled || undefined}
            onClick={fire}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                fire();
              }
            }}
            className={cn(
              "flex w-full min-w-0 flex-col gap-1.5 rounded-card border border-border bg-surface-raised p-2.5 text-left",
              "cursor-pointer transition-colors hover:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
              disabled && "opacity-60",
            )}
          >
            {label ? (
              <div className="text-sm font-semibold text-foreground">
                {label}
              </div>
            ) : null}
            {renderedChildren}
          </button>
        );
      }
      return (
        <div className="flex min-w-0 flex-col gap-1.5 rounded-card border border-border bg-surface-raised p-2.5">
          {label ? (
            <div className="text-sm font-semibold text-foreground">{label}</div>
          ) : null}
          {renderedChildren}
        </div>
      );
    }
    case "section":
      return (
        <SectionNode
          node={node}
          path={path}
          depth={depth}
          shared={nodeShared}
        />
      );
    case "tabs":
      return (
        <TabsNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "grid": {
      const columns = clampColumns(node.columns);
      return (
        <div
          data-plugin-grid-columns={columns}
          className={cn("grid min-w-0 gap-2.5", GRID_COLUMN_CLASSES[columns])}
        >
          {renderedChildren}
        </div>
      );
    }
    case "divider":
      return <hr className="w-full border-0 border-t border-border" />;
    case "text":
      return (
        <p
          className={cn(
            "text-sm leading-relaxed text-foreground [overflow-wrap:anywhere]",
            node.monospace === true && "font-mono text-xs",
          )}
        >
          {text}
        </p>
      );
    case "badge":
      return <Badge tone={badgeTone(node.tone)}>{text}</Badge>;
    case "table":
      return (
        <TableNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "empty_state": {
      const Icon = getPluginSectionIcon(node.icon);
      const body = node.text ?? node.value ?? "";
      return (
        <div className="flex min-w-0 flex-col items-center gap-1.5 rounded-card border border-dashed border-border bg-surface-muted/40 px-4 py-6 text-center">
          <span
            data-plugin-icon={node.icon ?? "blocks"}
            className="inline-flex text-muted-foreground"
          >
            <Icon aria-hidden="true" className="size-6" />
          </span>
          {node.label ? (
            <div className="text-sm font-semibold text-foreground">
              {node.label}
            </div>
          ) : null}
          {body ? (
            <p className="max-w-md text-xs leading-relaxed text-muted-foreground">
              {body}
            </p>
          ) : null}
          {renderedChildren}
        </div>
      );
    }
    case "button":
      return (
        <ButtonNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "input":
      return (
        <InputNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "textarea":
      return (
        <TextareaNode
          node={node}
          path={path}
          depth={depth}
          shared={nodeShared}
        />
      );
    case "select":
      return (
        <SelectNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "switch":
      return (
        <SwitchNode node={node} path={path} depth={depth} shared={nodeShared} />
      );
    case "checkbox":
      return (
        <CheckboxNode
          node={node}
          path={path}
          depth={depth}
          shared={nodeShared}
        />
      );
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
  const [formValues, setFormValues] = useState<FormValues>(() =>
    collectInitialFormValues(nodes),
  );
  const formValuesRef = useRef<FormValues>(formValues);
  const previousDefaultsRef = useRef<FormValues>({});
  const timersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(
    new Map(),
  );
  const [pendingAction, setPendingAction] = useState<string | null>(null);

  useEffect(() => {
    const defaults = collectInitialFormValues(nodes);
    const previousDefaults = previousDefaultsRef.current;
    const next = { ...formValuesRef.current };
    let changed = false;
    for (const [key, value] of Object.entries(defaults)) {
      if (!(key in next)) {
        next[key] = value;
        changed = true;
      } else if (
        Object.hasOwn(previousDefaults, key) &&
        previousDefaults[key] !== value
      ) {
        next[key] = value;
        changed = true;
      }
    }
    previousDefaultsRef.current = defaults;
    if (changed) {
      formValuesRef.current = next;
      setFormValues(next);
    }
  }, [nodes]);

  useEffect(
    () => () => {
      for (const timer of timersRef.current.values()) {
        clearTimeout(timer);
      }
      timersRef.current.clear();
    },
    [],
  );

  const clearPendingTimer = useCallback((fieldKey: string) => {
    const existing = timersRef.current.get(fieldKey);
    if (existing !== undefined) {
      clearTimeout(existing);
      timersRef.current.delete(fieldKey);
    }
  }, []);

  const onFieldChange = useCallback<OnFieldChange>(
    (fieldKey, value, options) => {
      const next: FormValues = { ...formValuesRef.current, [fieldKey]: value };
      formValuesRef.current = next;
      setFormValues(next);
      const actionId = options.actionId?.trim();
      if (!actionId) {
        return;
      }
      const fire = (latestValue: FormValue) => {
        if (!onAction) {
          return;
        }
        void Promise.resolve(
          onAction(actionId, {
            field_id: fieldKey,
            value: latestValue,
            form_values: { ...formValuesRef.current },
          }),
        ).catch(() => undefined);
      };
      clearPendingTimer(fieldKey);
      if (options.immediate) {
        fire(value);
        return;
      }
      const timer = setTimeout(() => {
        timersRef.current.delete(fieldKey);
        fire(value);
      }, TEXT_DEBOUNCE_MS);
      timersRef.current.set(fieldKey, timer);
    },
    [clearPendingTimer, onAction],
  );

  return (
    <div className={cn("flex min-w-0 flex-col gap-2", className)}>
      {nodes.map((node, index) => (
        <PluginTreeNode
          key={index}
          node={node}
          path={String(index)}
          depth={0}
          formValues={formValues}
          onFieldChange={onFieldChange}
          onAction={onAction}
          pendingAction={pendingAction}
          onPendingAction={setPendingAction}
        />
      ))}
    </div>
  );
}
