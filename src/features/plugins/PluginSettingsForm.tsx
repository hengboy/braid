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

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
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

const SELECT_CLASS =
  "h-9 w-full rounded-md border border-border bg-surface-raised px-2 text-sm text-foreground transition-colors hover:border-border-strong focus-visible:border-accent focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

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

  return (
    <form
      className={cn("flex flex-col gap-3", className)}
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      {settings.map((setting) => {
        const inputId = `${idPrefix}-${setting.key}`;
        const value = values[setting.key];
        return (
          <div
            key={setting.key}
            className="flex flex-col gap-1 rounded-lg border border-border bg-surface p-3"
          >
            {setting.type === "boolean" ? (
              <div className="flex items-start justify-between gap-3">
                <label
                  htmlFor={inputId}
                  className="flex min-w-0 flex-col gap-0.5 text-xs"
                >
                  <span className="font-medium text-foreground">
                    {setting.title}
                  </span>
                  {setting.description ? (
                    <span className="text-muted-foreground">
                      {setting.description}
                    </span>
                  ) : null}
                </label>
                <Checkbox
                  id={inputId}
                  aria-label={setting.title}
                  checked={Boolean(value)}
                  disabled={readOnly || saving}
                  onCheckedChange={(checked) =>
                    updateValue(setting.key, checked)
                  }
                />
              </div>
            ) : (
              <>
                <label
                  htmlFor={inputId}
                  className="flex flex-col gap-0.5 text-xs"
                >
                  <span className="font-medium text-foreground">
                    {setting.title}
                  </span>
                  {setting.description ? (
                    <span className="text-muted-foreground">
                      {setting.description}
                    </span>
                  ) : null}
                </label>
                {setting.enum.length > 0 &&
                (setting.type === "string" || setting.type === "unknown") ? (
                  <select
                    id={inputId}
                    aria-label={setting.title}
                    className={SELECT_CLASS}
                    value={typeof value === "string" ? value : ""}
                    disabled={readOnly || saving}
                    onChange={(event) =>
                      updateValue(setting.key, event.currentTarget.value)
                    }
                  >
                    {!setting.enum.includes(String(value)) ? (
                      <option value={typeof value === "string" ? value : ""}>
                        {typeof value === "string" && value.length > 0
                          ? value
                          : "Select…"}
                      </option>
                    ) : null}
                    {setting.enum.map((option) => (
                      <option key={option} value={option}>
                        {option}
                      </option>
                    ))}
                  </select>
                ) : (
                  <Input
                    id={inputId}
                    aria-label={setting.title}
                    type={
                      setting.type === "number" || setting.type === "integer"
                        ? "number"
                        : "text"
                    }
                    step={setting.type === "integer" ? 1 : undefined}
                    value={typeof value === "string" ? value : String(value)}
                    disabled={readOnly || saving}
                    onChange={(event) =>
                      updateValue(setting.key, event.currentTarget.value)
                    }
                  />
                )}
              </>
            )}
          </div>
        );
      })}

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
