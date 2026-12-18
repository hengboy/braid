import type {
  AnalysisRunnerPreferences,
  ComposerDefaultPreferences,
  FavoriteModelPreference,
} from "@braid/client-runtime";
import type { ProviderSummary } from "@braid/protocol-ts";
import { Plus, X } from "lucide-react";
import { useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  PERMISSION_MODE_OPTIONS,
  resolveAnalysisRunner,
  resolveComposerDefaults,
  supportedPermissionModes,
} from "../thread";

export type ComposerSettingsPanelProps = {
  availableProviders?: readonly ProviderSummary[];
  composerDefaults?: ComposerDefaultPreferences;
  onComposerDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
  analysisRunner?: AnalysisRunnerPreferences;
  onAnalysisRunnerChange?: (runner: AnalysisRunnerPreferences) => void;
  favoriteModels?: readonly FavoriteModelPreference[];
  onToggleFavoriteModel?: (providerId: string, modelId: string) => void;
};

const SELECT_CLASS =
  "h-8 w-full rounded-md border border-border bg-surface-raised px-2 text-xs text-foreground transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45";

function providerLabel(provider: ProviderSummary): string {
  return provider.display_name.trim() || provider.provider_id;
}

/**
 * Settings → Composer. New-draft defaults resolve through the same clamping
 * helper the composer uses, so a provider declaration or a retired model never
 * leaves an unusable posture stored. Full Access stays selectable because
 * providers advertise it; it carries an explicit warning while selected.
 * Favorite models can be removed from the list or pinned from the remaining
 * provider catalog.
 */
export function ComposerSettingsPanel({
  availableProviders,
  composerDefaults,
  onComposerDefaultsChange,
  analysisRunner,
  onAnalysisRunnerChange,
  favoriteModels,
  onToggleFavoriteModel,
}: ComposerSettingsPanelProps) {
  const t = useT();
  const [selectedAddIndex, setSelectedAddIndex] = useState(0);
  const providers = availableProviders ?? [];
  const favorites = favoriteModels ?? [];
  const resolved = resolveComposerDefaults(composerDefaults, providers);
  const analysisMode = analysisRunner?.mode === "custom" ? "custom" : "follow";
  const effectiveAnalysisRunner = resolveAnalysisRunner(
    analysisRunner,
    composerDefaults,
    providers,
  );
  const analysisEditable = onAnalysisRunnerChange !== undefined;
  const analysisProvider = providers.find(
    (provider) => provider.provider_id === effectiveAnalysisRunner.providerId,
  );
  const analysisModel = analysisProvider?.models.find(
    (model) => model.model_id === effectiveAnalysisRunner.modelId,
  );
  const analysisReasoningSupported =
    analysisProvider !== undefined &&
    analysisProvider.capabilities.supports_reasoning_effort !== false;
  const analysisEffortOptions = analysisReasoningSupported
    ? (analysisModel?.reasoning_efforts ?? [])
    : [];

  const commitAnalysisRunner = (next: AnalysisRunnerPreferences) => {
    if (!onAnalysisRunnerChange) {
      return;
    }
    onAnalysisRunnerChange({
      mode: next.mode,
      providerId: next.providerId,
      modelId: next.modelId,
      reasoningEffort: next.reasoningEffort,
    });
  };

  const handleAnalysisModeChange = (mode: "follow" | "custom") => {
    if (!analysisEditable) {
      return;
    }
    commitAnalysisRunner({
      mode,
      providerId:
        analysisRunner?.providerId ?? effectiveAnalysisRunner.providerId,
      modelId: analysisRunner?.modelId ?? effectiveAnalysisRunner.modelId,
      reasoningEffort:
        analysisRunner?.reasoningEffort !== undefined
          ? analysisRunner.reasoningEffort
          : effectiveAnalysisRunner.reasoningEffort,
    });
  };

  const handleAnalysisProviderChange = (providerId: string) => {
    if (!analysisEditable) {
      return;
    }
    const nextProvider = providers.find(
      (provider) => provider.provider_id === providerId,
    );
    if (!nextProvider) {
      return;
    }
    const firstModel = nextProvider.models[0];
    commitAnalysisRunner({
      mode: "custom",
      providerId: nextProvider.provider_id,
      modelId: firstModel?.model_id ?? "",
      reasoningEffort: firstModel?.default_reasoning_effort ?? null,
    });
  };

  const handleAnalysisModelChange = (modelId: string) => {
    if (!analysisEditable) {
      return;
    }
    const model = analysisProvider?.models.find(
      (candidate) => candidate.model_id === modelId,
    );
    commitAnalysisRunner({
      mode: "custom",
      providerId: effectiveAnalysisRunner.providerId,
      modelId,
      reasoningEffort: model?.default_reasoning_effort ?? null,
    });
  };

  const handleAnalysisEffortChange = (effort: string) => {
    if (!analysisEditable) {
      return;
    }
    commitAnalysisRunner({
      mode: "custom",
      providerId: effectiveAnalysisRunner.providerId,
      modelId: effectiveAnalysisRunner.modelId,
      reasoningEffort: effort === "" ? null : effort,
    });
  };

  const renderAnalysisRunnerSection = () => (
    <section className="flex flex-col gap-2">
      <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
        {t("Analysis tasks (pre-review / research)")}
      </h3>
      <p className="text-xs text-muted-foreground">
        {t(
          "The runner used by pull request pre-review and issue research on this host.",
        )}
      </p>
      <div className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3">
        <div className="flex flex-col gap-1.5">
          <span className="text-xs font-medium text-muted-foreground">
            {t("Runner mode")}
          </span>
          <fieldset
            aria-label={t("Analysis runner mode")}
            className="m-0 grid grid-cols-2 gap-2 border-0 p-0"
          >
            {(
              [
                ["follow", t("Follow new draft defaults")],
                ["custom", t("Custom")],
              ] as const
            ).map(([mode, label]) => {
              const selected = analysisMode === mode;
              return (
                <button
                  key={mode}
                  type="button"
                  aria-pressed={selected}
                  disabled={!analysisEditable}
                  onClick={() => handleAnalysisModeChange(mode)}
                  className={cn(
                    "rounded-md border px-2.5 py-1.5 text-left text-xs font-medium transition-colors",
                    "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus",
                    selected
                      ? "border-accent bg-accent/10 text-foreground"
                      : "border-border bg-surface-raised text-muted-foreground hover:border-border-strong hover:text-foreground",
                    !analysisEditable && "cursor-not-allowed opacity-45",
                  )}
                >
                  {label}
                </button>
              );
            })}
          </fieldset>
        </div>
        <div className="grid grid-cols-3 gap-2">
          <div className="flex min-w-0 flex-col gap-1">
            <label
              htmlFor="settings-analysis-provider"
              className="text-xs font-medium text-muted-foreground"
            >
              {t("Analysis provider")}
            </label>
            <select
              id="settings-analysis-provider"
              className={SELECT_CLASS}
              value={effectiveAnalysisRunner.providerId}
              disabled={!analysisEditable || analysisMode !== "custom"}
              onChange={(event) =>
                handleAnalysisProviderChange(event.target.value)
              }
            >
              {providers.map((provider) => (
                <option key={provider.provider_id} value={provider.provider_id}>
                  {provider.display_name}
                </option>
              ))}
            </select>
          </div>
          <div className="flex min-w-0 flex-col gap-1">
            <label
              htmlFor="settings-analysis-model"
              className="text-xs font-medium text-muted-foreground"
            >
              {t("Analysis model")}
            </label>
            <select
              id="settings-analysis-model"
              className={SELECT_CLASS}
              value={effectiveAnalysisRunner.modelId}
              disabled={!analysisEditable || analysisMode !== "custom"}
              onChange={(event) =>
                handleAnalysisModelChange(event.target.value)
              }
            >
              {(analysisProvider?.models ?? []).map((model) => (
                <option key={model.model_id} value={model.model_id}>
                  {model.display_name}
                </option>
              ))}
            </select>
          </div>
          <div className="flex min-w-0 flex-col gap-1">
            <label
              htmlFor="settings-analysis-effort"
              className="text-xs font-medium text-muted-foreground"
            >
              {t("Analysis reasoning effort")}
            </label>
            <select
              id="settings-analysis-effort"
              className={SELECT_CLASS}
              value={effectiveAnalysisRunner.reasoningEffort ?? ""}
              disabled={
                !analysisEditable ||
                analysisMode !== "custom" ||
                !analysisReasoningSupported
              }
              onChange={(event) =>
                handleAnalysisEffortChange(event.target.value)
              }
            >
              <option value="">{t("Model default")}</option>
              {analysisEffortOptions.map((effort) => (
                <option key={effort} value={effort}>
                  {effort}
                </option>
              ))}
            </select>
          </div>
        </div>
        <p className="text-xs text-muted-foreground">
          {t("Effective")}:{" "}
          {effectiveAnalysisRunner.available
            ? [
                effectiveAnalysisRunner.providerLabel,
                effectiveAnalysisRunner.modelLabel,
                effectiveAnalysisRunner.reasoningEffort,
              ]
                .filter(Boolean)
                .join(" · ")
            : t("No analysis runner available on this host.")}
        </p>
        <p className="text-[0.65rem] text-muted-foreground">
          {t(
            "Analysis tasks are always read-only and ignore permission modes.",
          )}
        </p>
      </div>
    </section>
  );

  if (
    providers.length === 0 ||
    !providers.some((provider) => provider.models.length > 0)
  ) {
    return (
      <div className="flex flex-col gap-4">
        <section className="flex flex-col gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("New draft defaults")}
          </h3>
          <div className="rounded-md border border-border bg-surface p-3">
            <p className="text-xs text-muted-foreground">
              {t("No models are available on this host.")}
            </p>
          </div>
        </section>
        {renderAnalysisRunnerSection()}
      </div>
    );
  }

  const editable = onComposerDefaultsChange !== undefined;
  const currentProvider = providers.find(
    (provider) => provider.provider_id === resolved.providerId,
  );
  const currentModel = currentProvider?.models.find(
    (model) => model.model_id === resolved.modelId,
  );
  const reasoningSupported =
    currentProvider !== undefined &&
    currentProvider.capabilities.supports_reasoning_effort !== false;
  const supportedModes = new Set(
    supportedPermissionModes(currentProvider?.capabilities.permission_modes),
  );
  const permissionOptions = PERMISSION_MODE_OPTIONS.filter((option) =>
    supportedModes.has(option.value),
  );

  const commit = (candidate: ComposerDefaultPreferences) => {
    if (!onComposerDefaultsChange) {
      return;
    }
    const next = resolveComposerDefaults(candidate, providers);
    onComposerDefaultsChange({
      providerId: next.providerId,
      modelId: next.modelId,
      reasoningEffort: next.reasoningEffort,
      permissionMode: next.permissionMode,
    });
  };

  const handleProviderChange = (providerId: string) => {
    if (!editable) {
      return;
    }
    const nextProvider = providers.find(
      (provider) => provider.provider_id === providerId,
    );
    if (!nextProvider) {
      return;
    }
    const firstModel = nextProvider.models[0];
    commit({
      providerId: nextProvider.provider_id,
      modelId: firstModel?.model_id ?? "",
      reasoningEffort: firstModel?.default_reasoning_effort ?? null,
      permissionMode: resolved.permissionMode,
    });
  };

  const handleModelChange = (modelId: string) => {
    if (!editable) {
      return;
    }
    const model = currentProvider?.models.find(
      (candidate) => candidate.model_id === modelId,
    );
    commit({
      providerId: resolved.providerId,
      modelId,
      reasoningEffort: model?.default_reasoning_effort ?? null,
      permissionMode: resolved.permissionMode,
    });
  };

  const handleEffortChange = (effort: string) => {
    if (!editable) {
      return;
    }
    commit({
      ...resolved,
      reasoningEffort: effort === "" ? null : effort,
    });
  };

  const resolvedFavorites = favorites.flatMap((favorite) => {
    const provider = providers.find(
      (candidate) => candidate.provider_id === favorite.providerId,
    );
    const model = provider?.models.find(
      (candidate) => candidate.model_id === favorite.modelId,
    );
    return provider && model ? [{ favorite, provider, model }] : [];
  });

  const favoritedKeys = new Set(
    favorites.map((favorite) => `${favorite.providerId}:${favorite.modelId}`),
  );
  const addablePairs = providers.flatMap((provider) =>
    provider.models
      .filter(
        (model) =>
          !favoritedKeys.has(`${provider.provider_id}:${model.model_id}`),
      )
      .map((model) => ({
        providerId: provider.provider_id,
        providerName: providerLabel(provider),
        modelId: model.model_id,
        modelName: model.display_name.trim() || model.model_id,
      })),
  );
  const addIndex =
    selectedAddIndex < addablePairs.length ? selectedAddIndex : 0;
  const selectedPair = addablePairs[addIndex];

  return (
    <div className="flex flex-col gap-4">
      <section className="flex flex-col gap-2">
        <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
          {t("New draft defaults")}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t(
            "The starting posture for every new draft on this host. You can still change it per thread.",
          )}
        </p>
        <div className="flex flex-col gap-3 rounded-md border border-border bg-surface p-3">
          <div className="grid grid-cols-3 gap-2">
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="settings-composer-provider"
                className="text-xs font-medium text-muted-foreground"
              >
                {t("Provider")}
              </label>
              <select
                id="settings-composer-provider"
                className={SELECT_CLASS}
                value={resolved.providerId}
                disabled={!editable}
                onChange={(event) => handleProviderChange(event.target.value)}
              >
                {providers.map((provider) => (
                  <option
                    key={provider.provider_id}
                    value={provider.provider_id}
                  >
                    {provider.display_name}
                  </option>
                ))}
              </select>
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="settings-composer-model"
                className="text-xs font-medium text-muted-foreground"
              >
                {t("Model")}
              </label>
              <select
                id="settings-composer-model"
                className={SELECT_CLASS}
                value={resolved.modelId}
                disabled={!editable}
                onChange={(event) => handleModelChange(event.target.value)}
              >
                {(currentProvider?.models ?? []).map((model) => (
                  <option key={model.model_id} value={model.model_id}>
                    {model.display_name}
                  </option>
                ))}
              </select>
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <label
                htmlFor="settings-composer-effort"
                className="text-xs font-medium text-muted-foreground"
              >
                {t("Reasoning effort")}
              </label>
              <select
                id="settings-composer-effort"
                className={SELECT_CLASS}
                value={resolved.reasoningEffort ?? ""}
                disabled={!editable || !reasoningSupported}
                onChange={(event) => handleEffortChange(event.target.value)}
              >
                <option value="">{t("Model default")}</option>
                {reasoningSupported
                  ? (currentModel?.reasoning_efforts ?? []).map((effort) => (
                      <option key={effort} value={effort}>
                        {effort}
                      </option>
                    ))
                  : null}
              </select>
            </div>
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="text-xs font-medium text-muted-foreground">
              {t("Default permission mode")}
            </span>
            <div
              role="radiogroup"
              aria-label={t("Default permission mode")}
              className="grid grid-cols-2 gap-2"
            >
              {permissionOptions.map((option) => {
                const Icon = option.icon;
                const selected = resolved.permissionMode === option.value;
                return (
                  <label
                    key={option.value}
                    className={cn(
                      "relative flex cursor-pointer items-start gap-2 rounded-md border px-2.5 py-2 text-left transition-colors focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-focus",
                      selected
                        ? "border-accent bg-accent/10"
                        : "border-border bg-surface-raised hover:border-border-strong hover:bg-surface-muted",
                      !editable && "cursor-not-allowed opacity-45",
                    )}
                  >
                    <input
                      type="radio"
                      name="settings-composer-permission"
                      value={option.value}
                      aria-label={t(option.label)}
                      checked={selected}
                      disabled={!editable}
                      onChange={() =>
                        commit({
                          ...resolved,
                          permissionMode: option.value,
                        })
                      }
                      className="sr-only"
                    />
                    <Icon
                      aria-hidden="true"
                      className={cn(
                        "mt-0.5 size-3.5 shrink-0",
                        selected ? "text-accent" : "text-muted-foreground",
                      )}
                    />
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="text-xs font-medium text-foreground">
                        {t(option.label)}
                      </span>
                      <span className="text-[0.65rem] text-muted-foreground">
                        {t(option.description)}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>
          </div>
          {resolved.permissionMode === "full_access" ? (
            <div className="rounded-md border border-warning/30 bg-warning-surface px-2.5 py-2 text-xs text-warning">
              <p className="font-medium">
                {t("Full Access skips all permission checks.")}
              </p>
              <p className="mt-0.5">
                {t(
                  "Every new draft will start in this mode; change it before sending if you do not mean it.",
                )}
              </p>
            </div>
          ) : null}
          <p className="text-[0.65rem] text-muted-foreground">
            {t(
              "New drafts start in this mode. You can change it per thread before sending.",
            )}
          </p>
        </div>
      </section>
      {renderAnalysisRunnerSection()}
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
            {t("Favorite models")}
          </h3>
          <Badge tone="neutral">
            {t("{count} pinned", { count: favorites.length })}
          </Badge>
        </div>
        <p className="text-xs text-muted-foreground">
          {t("Shown first in the composer model picker on this host.")}
        </p>
        {resolvedFavorites.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t(
              "No favorite models yet. Pick one below to pin it in the composer model picker.",
            )}
          </p>
        ) : (
          <ul className="flex flex-col gap-2">
            {resolvedFavorites.map(({ favorite, provider, model }) => {
              const name = providerLabel(provider);
              const glyph = name.slice(0, 1).toUpperCase() || "?";
              return (
                <li
                  key={`${favorite.providerId}:${favorite.modelId}`}
                  className="flex items-center gap-2 rounded-md border border-border bg-surface p-2"
                >
                  <span className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-surface-muted text-xs font-semibold text-muted-foreground">
                    {glyph}
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-sm font-medium text-foreground">
                      {model.display_name}
                    </span>
                    <span className="truncate font-mono text-xs text-muted-foreground">
                      {name} · {favorite.modelId}
                    </span>
                  </span>
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7 w-7 shrink-0 px-0"
                    aria-label={t("Remove {name} from favorites", {
                      name: model.display_name,
                    })}
                    title={t("Remove favorite")}
                    disabled={onToggleFavoriteModel === undefined}
                    onClick={() =>
                      onToggleFavoriteModel?.(
                        favorite.providerId,
                        favorite.modelId,
                      )
                    }
                  >
                    <X aria-hidden="true" className="size-3.5" />
                  </Button>
                </li>
              );
            })}
          </ul>
        )}
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center gap-2">
            <select
              aria-label={t("Add favorite model")}
              className={SELECT_CLASS}
              value={addablePairs.length > 0 ? String(addIndex) : ""}
              disabled={addablePairs.length === 0}
              onChange={(event) =>
                setSelectedAddIndex(Number(event.target.value))
              }
            >
              {addablePairs.map((pair, index) => (
                <option
                  key={`${pair.providerId}:${pair.modelId}`}
                  value={String(index)}
                >
                  {`${pair.providerName} · ${pair.modelName}`}
                </option>
              ))}
            </select>
            <Button
              size="sm"
              variant="secondary"
              className="shrink-0"
              disabled={onToggleFavoriteModel === undefined || !selectedPair}
              onClick={() => {
                if (selectedPair) {
                  onToggleFavoriteModel?.(
                    selectedPair.providerId,
                    selectedPair.modelId,
                  );
                }
              }}
            >
              <Plus aria-hidden="true" className="size-3.5" />
              {t("Add favorite")}
            </Button>
          </div>
          {addablePairs.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("All available models are already in your favorites.")}
            </p>
          ) : null}
        </div>
      </section>
    </div>
  );
}
