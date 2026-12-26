import type {
  PluginSettingContribution,
  PluginSettingsResponse,
  PluginSettingsUpdateRequest,
} from "@braid/protocol-ts";
import { useEffect, useId, useState } from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { failureOr } from "@/lib/errors";
import { cn } from "@/lib/utils";

export type PluginSettingsClient = {
  getPluginSettings(key: string): Promise<PluginSettingsResponse>;
  updatePluginSettings(
    key: string,
    request: PluginSettingsUpdateRequest,
  ): Promise<PluginSettingsResponse>;
};

export type PluginSettingsFormProps = {
  client: PluginSettingsClient;
  pluginKey: string;
  settings: readonly PluginSettingContribution[];
  readOnly?: boolean;
  className?: string;
};

type FieldValue = string | boolean;

type SettingControl =
  | "text"
  | "textarea"
  | "password"
  | "number"
  | "select"
  | "switch"
  | "checkbox";

const EXPLICIT_CONTROLS: readonly SettingControl[] = [
  "text",
  "textarea",
  "password",
  "number",
  "select",
  "switch",
  "checkbox",
];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Resolves which native control renders one setting. An explicit `control` wins
 * unless it is absent/unknown; otherwise the declared type infers the control.
 * `secret` always masks the value behind a password input.
 */
export function resolvePluginSettingControl(
  setting: PluginSettingContribution,
): SettingControl {
  if (setting.secret && setting.type !== "boolean") {
    return "password";
  }
  const explicit = setting.control;
  if (
    explicit &&
    explicit !== "unknown" &&
    (EXPLICIT_CONTROLS as readonly string[]).includes(explicit)
  ) {
    return explicit as SettingControl;
  }
  if (setting.type === "boolean") {
    return "checkbox";
  }
  if (
    (setting.type === "string" || setting.type === "unknown") &&
    setting.enum.length > 0
  ) {
    return "select";
  }
  if (setting.type === "number" || setting.type === "integer") {
    return "number";
  }
  return "text";
}

function defaultFieldValue(setting: PluginSettingContribution): FieldValue {
  const raw = setting.default as unknown;
  if (setting.type === "boolean") {
    if (typeof raw === "boolean") {
      return raw;
    }
    if (typeof raw === "string") {
      return raw === "true";
    }
    return false;
  }
  if (setting.type === "string" || setting.type === "unknown") {
    if (typeof raw === "string") {
      return raw;
    }
    if (setting.enum.length > 0) {
      return setting.enum[0] ?? "";
    }
    if (typeof raw === "number" || typeof raw === "boolean") {
      return String(raw);
    }
    return "";
  }
  // number / integer
  if (typeof raw === "number") {
    return String(raw);
  }
  if (typeof raw === "string") {
    return raw;
  }
  return "";
}

function fieldValueFromRaw(
  setting: PluginSettingContribution,
  raw: unknown,
): FieldValue {
  if (raw === undefined || raw === null) {
    return defaultFieldValue(setting);
  }
  if (setting.type === "boolean") {
    return typeof raw === "boolean" ? raw : Boolean(raw);
  }
  if (typeof raw === "string" || typeof raw === "number") {
    return String(raw);
  }
  return defaultFieldValue(setting);
}

function valuesFromResponse(
  settings: readonly PluginSettingContribution[],
  response: PluginSettingsResponse,
): Record<string, FieldValue> {
  const source = isRecord(response.values) ? response.values : {};
  const next: Record<string, FieldValue> = {};
  for (const setting of settings) {
    next[setting.key] = fieldValueFromRaw(setting, source[setting.key]);
  }
  return next;
}

function serializeValues(
  settings: readonly PluginSettingContribution[],
  values: Record<string, FieldValue>,
): Record<string, unknown> {
  const serialized: Record<string, unknown> = {};
  for (const setting of settings) {
    const value = values[setting.key];
    if (setting.type === "boolean") {
      serialized[setting.key] = Boolean(value);
    } else if (setting.type === "number" || setting.type === "integer") {
      const parsed = Number(value);
      const safe = Number.isFinite(parsed) ? parsed : 0;
      serialized[setting.key] =
        setting.type === "integer" ? Math.trunc(safe) : safe;
    } else {
      serialized[setting.key] = value === undefined ? "" : String(value);
    }
  }
  return serialized;
}

function coerceBoolean(value: unknown): boolean {
  if (typeof value === "boolean") {
    return value;
  }
  if (typeof value === "string") {
    return value === "true" || value === "1";
  }
  if (typeof value === "number") {
    return value !== 0;
  }
  return Boolean(value);
}

function dependencyMatches(
  controlling: PluginSettingContribution,
  current: FieldValue | undefined,
  expected: unknown,
): boolean {
  if (controlling.type === "boolean") {
    return coerceBoolean(current) === coerceBoolean(expected);
  }
  if (
    controlling.type === "number" ||
    controlling.type === "integer" ||
    typeof expected === "number"
  ) {
    const raw =
      typeof current === "string" && current.trim() === ""
        ? Number.NaN
        : Number(current);
    const target = Number(expected);
    if (Number.isFinite(raw) && Number.isFinite(target)) {
      return raw === target;
    }
  }
  return String(current ?? "") === String(expected ?? "");
}

/**
 * `depends_on` hides a field when the referenced setting does not equal
 * `depends_on.equals`. A missing dependency key keeps the field visible so a
 * partially declared manifest never hides its own controls.
 */
function dependencySatisfied(
  setting: PluginSettingContribution,
  settings: readonly PluginSettingContribution[],
  values: Record<string, FieldValue>,
): boolean {
  const dependency = setting.depends_on;
  if (!dependency) {
    return true;
  }
  const controlling = settings.find((entry) => entry.key === dependency.key);
  if (!controlling) {
    return true;
  }
  return dependencyMatches(
    controlling,
    values[dependency.key],
    dependency.equals,
  );
}

type SettingGroup = {
  name: string | null;
  settings: PluginSettingContribution[];
};

function groupSettings(
  settings: readonly PluginSettingContribution[],
): SettingGroup[] {
  const groups: SettingGroup[] = [];
  const ungrouped = settings.filter((setting) => !setting.group?.trim());
  if (ungrouped.length > 0) {
    groups.push({ name: null, settings: ungrouped });
  }
  const byName = new Map<string, PluginSettingContribution[]>();
  for (const setting of settings) {
    const name = setting.group?.trim();
    if (!name) {
      continue;
    }
    const bucket = byName.get(name) ?? [];
    bucket.push(setting);
    byName.set(name, bucket);
  }
  for (const [name, entries] of byName) {
    groups.push({ name, settings: entries });
  }
  return groups;
}

const SELECT_CLASS =
  "h-9 w-full rounded-md border border-border bg-surface-raised px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

const TEXTAREA_CLASS =
  "min-h-20 w-full resize-y rounded-md border border-border bg-surface-raised px-2 py-1.5 text-sm text-foreground transition-colors placeholder:text-muted-foreground/70 hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

/**
 * Declarative settings form generated from `PluginSettingContribution[]`.
 * Values are loaded through the plugin settings endpoint and saved as one
 * typed object without any plugin-supplied markup or scripts.
 */
export function PluginSettingsForm({
  client,
  pluginKey,
  settings,
  readOnly = false,
  className,
}: PluginSettingsFormProps) {
  const idPrefix = useId();
  const [values, setValues] = useState<Record<string, FieldValue>>(() =>
    Object.fromEntries(
      settings.map((setting) => [setting.key, defaultFieldValue(setting)]),
    ),
  );
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [retryTick, setRetryTick] = useState(0);
  const [saving, setSaving] = useState(false);
  const [feedback, setFeedback] = useState<{
    tone: "success" | "danger";
    message: string;
  } | null>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setLoadError(null);
    void client
      .getPluginSettings(pluginKey)
      .then((response) => {
        if (cancelled) {
          return;
        }
        setValues(valuesFromResponse(settings, response));
        setLoading(false);
      })
      .catch((caught: unknown) => {
        if (cancelled) {
          return;
        }
        setLoadError(failureOr(caught, "Could not load plugin settings."));
        setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [client, pluginKey, retryTick, settings]);

  if (settings.length === 0) {
    return null;
  }

  if (loading) {
    return (
      <div
        role="status"
        aria-label="Loading plugin settings"
        className={cn("flex flex-col gap-2", className)}
      >
        <Skeleton className="h-4 w-1/3 rounded-md" />
        <Skeleton className="h-9 w-full rounded-md" />
        <Skeleton className="h-4 w-1/4 rounded-md" />
      </div>
    );
  }

  if (loadError) {
    return (
      <div
        role="alert"
        className={cn(
          "flex flex-col gap-2 rounded-lg border border-danger/35 bg-danger-surface p-3 text-xs text-danger",
          className,
        )}
      >
        <span>{loadError}</span>
        <div>
          <Button
            size="sm"
            variant="secondary"
            onClick={() => setRetryTick((tick) => tick + 1)}
          >
            Retry
          </Button>
        </div>
      </div>
    );
  }

  const updateValue = (key: string, value: FieldValue) => {
    setValues((current) => ({ ...current, [key]: value }));
    setFeedback(null);
  };

  const save = async () => {
    if (readOnly) {
      return;
    }
    setSaving(true);
    setFeedback(null);
    try {
      const response = await client.updatePluginSettings(pluginKey, {
        values: serializeValues(settings, values),
      });
      setValues(valuesFromResponse(settings, response));
      setFeedback({ tone: "success", message: "Settings saved." });
    } catch (caught: unknown) {
      setFeedback({
        tone: "danger",
        message: failureOr(caught, "Could not save plugin settings."),
      });
    } finally {
      setSaving(false);
    }
  };

  const disabled = readOnly || saving;
  const visible = settings.filter((setting) =>
    dependencySatisfied(setting, settings, values),
  );
  const groups = groupSettings(visible);

  const renderLabel = (setting: PluginSettingContribution, inputId: string) => (
    <label htmlFor={inputId} className="flex flex-col gap-0.5 text-xs">
      <span className="font-medium text-foreground">{setting.title}</span>
      {setting.description ? (
        <span className="text-muted-foreground">{setting.description}</span>
      ) : null}
    </label>
  );

  const renderControl = (
    setting: PluginSettingContribution,
    inputId: string,
  ) => {
    const value = values[setting.key];
    const control = resolvePluginSettingControl(setting);
    const placeholder = setting.placeholder ?? undefined;
    const textValue = typeof value === "string" ? value : String(value);

    if (control === "checkbox" || control === "switch") {
      return (
        <div className="flex items-start justify-between gap-3">
          <label
            htmlFor={inputId}
            className="flex min-w-0 flex-col gap-0.5 text-xs"
          >
            <span className="font-medium text-foreground">{setting.title}</span>
            {setting.description ? (
              <span className="text-muted-foreground">
                {setting.description}
              </span>
            ) : null}
          </label>
          {control === "checkbox" ? (
            <Checkbox
              id={inputId}
              aria-label={setting.title}
              checked={Boolean(value)}
              disabled={disabled}
              onCheckedChange={(checked) => updateValue(setting.key, checked)}
            />
          ) : (
            <button
              type="button"
              id={inputId}
              role="switch"
              aria-label={setting.title}
              aria-checked={value === true}
              disabled={disabled}
              onClick={() => updateValue(setting.key, value !== true)}
              className={cn(
                "relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors",
                "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                "disabled:cursor-not-allowed disabled:opacity-45",
                value === true
                  ? "border-accent bg-accent"
                  : "border-border bg-surface-muted",
              )}
            >
              <span
                aria-hidden="true"
                className={cn(
                  "inline-block size-3.5 rounded-full shadow-sm transition-transform",
                  value === true
                    ? "translate-x-4 bg-accent-foreground"
                    : "translate-x-0.5 bg-surface-raised",
                )}
              />
            </button>
          )}
        </div>
      );
    }

    return (
      <>
        {renderLabel(setting, inputId)}
        {control === "textarea" ? (
          <textarea
            id={inputId}
            aria-label={setting.title}
            className={TEXTAREA_CLASS}
            placeholder={placeholder}
            value={textValue}
            disabled={disabled}
            onChange={(event) =>
              updateValue(setting.key, event.currentTarget.value)
            }
          />
        ) : control === "select" ? (
          <select
            id={inputId}
            aria-label={setting.title}
            className={SELECT_CLASS}
            value={textValue}
            disabled={disabled}
            onChange={(event) =>
              updateValue(setting.key, event.currentTarget.value)
            }
          >
            {!setting.enum.includes(textValue) ? (
              <option value={textValue}>
                {textValue.length > 0 ? textValue : "Select…"}
              </option>
            ) : null}
            {setting.enum.map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </select>
        ) : control === "number" ? (
          <Input
            id={inputId}
            aria-label={setting.title}
            type="number"
            placeholder={placeholder}
            min={setting.min ?? undefined}
            max={setting.max ?? undefined}
            step={setting.step ?? (setting.type === "integer" ? 1 : undefined)}
            value={textValue}
            disabled={disabled}
            onChange={(event) =>
              updateValue(setting.key, event.currentTarget.value)
            }
          />
        ) : (
          <Input
            id={inputId}
            aria-label={setting.title}
            type={control === "password" ? "password" : "text"}
            placeholder={placeholder}
            value={textValue}
            disabled={disabled}
            onChange={(event) =>
              updateValue(setting.key, event.currentTarget.value)
            }
          />
        )}
      </>
    );
  };

  return (
    <form
      className={cn("flex flex-col gap-3", className)}
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      {groups.map((group) => (
        <div
          key={group.name ?? "__ungrouped__"}
          className="flex flex-col gap-2"
        >
          {group.name ? (
            <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
              {group.name}
            </h3>
          ) : null}
          {group.settings.map((setting) => {
            const inputId = `${idPrefix}-${setting.key}`;
            return (
              <div
                key={setting.key}
                className="flex flex-col gap-1 rounded-lg border border-border bg-surface p-3"
              >
                {renderControl(setting, inputId)}
              </div>
            );
          })}
        </div>
      ))}

      {feedback ? (
        <div
          role={feedback.tone === "danger" ? "alert" : "status"}
          className={cn(
            "rounded-lg border px-3 py-2 text-xs",
            feedback.tone === "danger"
              ? "border-danger/35 bg-danger-surface text-danger"
              : "border-success/35 bg-success-surface text-success",
          )}
        >
          {feedback.message}
        </div>
      ) : null}

      <div className="flex justify-end">
        <Button
          type="submit"
          size="sm"
          disabled={readOnly || saving}
          variant="secondary"
        >
          {saving ? "Saving…" : "Save settings"}
        </Button>
      </div>
    </form>
  );
}
