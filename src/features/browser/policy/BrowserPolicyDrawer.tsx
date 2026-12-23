import type { BrowserClient } from "@braid/client-runtime";
import type { BrowserPolicy, BrowserSpace } from "@braid/protocol-ts";
import { Plus, ShieldCheck, Trash2, X } from "lucide-react";
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type BrowserSpaceAdvancedTab,
  BrowserSpaceAdvancedTabs,
} from "./BrowserSpaceAdvancedTabs";

type BrowserPolicyDrawerTab = "policy" | BrowserSpaceAdvancedTab;

const DRAWER_TABS: Array<{ id: BrowserPolicyDrawerTab; label: string }> = [
  { id: "policy", label: "Policy" },
  { id: "identity", label: "Identity & Cookies" },
  { id: "extensions", label: "Extensions" },
  { id: "passwords", label: "Passwords" },
];

export type BrowserPolicyDrawerProps = {
  open: boolean;
  onClose: () => void;
  spaces: BrowserSpace[];
  activeSpaceId: string | null;
  projectId: string | null;
  onSavePolicy: (
    spaceId: string,
    policy: BrowserPolicy,
  ) => Promise<void> | void;
  onCreateSpace?: (
    name: string,
    projectId: string | null,
  ) => Promise<void> | void;
  onDeleteSpace?: (spaceId: string) => Promise<void> | void;
  browserClient?: BrowserClient | null;
  onSpaceUpdated?: (space: BrowserSpace) => void;
};

type OriginField =
  | "allowed_origins"
  | "blocked_origins"
  | "trusted_dev_origins";

type StringListEditorProps = {
  label: string;
  values: string[];
  inputLabel: string;
  placeholder: string;
  emptyLabel: string;
  onAdd: (value: string) => void;
  onRemove: (value: string) => void;
};

function StringListEditor({
  label,
  values,
  inputLabel,
  placeholder,
  emptyLabel,
  onAdd,
  onRemove,
}: StringListEditorProps) {
  const t = useT();
  const [input, setInput] = useState("");

  const submit = () => {
    const trimmed = input.trim();
    if (!trimmed) {
      return;
    }
    onAdd(trimmed);
    setInput("");
  };

  return (
    <fieldset className="m-0 flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
      <legend className="p-0 text-[11px] font-semibold text-foreground">
        {label}
      </legend>
      {values.length === 0 ? (
        <p className="text-[10px] text-muted-foreground">{emptyLabel}</p>
      ) : (
        <ul className="flex flex-col gap-1">
          {values.map((value) => (
            <li
              key={value}
              className="flex items-center gap-1 rounded-sm bg-surface-muted px-1.5 py-0.5"
            >
              <code className="min-w-0 flex-1 truncate font-mono text-[10px] text-foreground">
                {value}
              </code>
              <button
                type="button"
                aria-label={t("Remove {value}", { value })}
                title={t("Remove {value}", { value })}
                onClick={() => onRemove(value)}
                className="inline-flex size-4 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-surface-raised hover:text-foreground"
              >
                <X aria-hidden="true" className="size-3" />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="flex items-center gap-1">
        <input
          aria-label={inputLabel}
          placeholder={placeholder}
          value={input}
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => setInput(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              submit();
            }
          }}
          className="h-6 min-w-0 flex-1 rounded-sm border border-border bg-surface-raised px-1.5 font-mono text-[10px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
        />
        <button
          type="button"
          aria-label={`${t("Add")} ${label}`}
          title={t("Add")}
          onClick={submit}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-sm border border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground"
        >
          <Plus aria-hidden="true" className="size-3" />
        </button>
      </div>
    </fieldset>
  );
}

type PortListEditorProps = {
  values: number[];
  onAdd: (value: number) => void;
  onRemove: (value: number) => void;
};

function PortListEditor({ values, onAdd, onRemove }: PortListEditorProps) {
  const t = useT();
  const [input, setInput] = useState("");

  const submit = () => {
    const trimmed = input.trim();
    if (!/^\d+$/.test(trimmed)) {
      return;
    }
    const port = Number.parseInt(trimmed, 10);
    if (port <= 0 || port > 65535) {
      return;
    }
    onAdd(port);
    setInput("");
  };

  return (
    <fieldset className="m-0 flex min-w-0 flex-col gap-1.5 rounded-lg border border-border bg-surface p-2">
      <legend className="p-0 text-[11px] font-semibold text-foreground">
        {t("Allowed localhost ports")}
      </legend>
      {values.length === 0 ? (
        <p className="text-[10px] text-muted-foreground">
          {t("No localhost ports allowed yet.")}
        </p>
      ) : (
        <ul className="flex flex-wrap gap-1">
          {values.map((port) => (
            <li
              key={port}
              className="flex items-center gap-1 rounded-full border border-border bg-surface-muted px-1.5 py-0.5 font-mono text-[10px] text-foreground"
            >
              {port}
              <button
                type="button"
                aria-label={t("Remove {value}", { value: String(port) })}
                title={t("Remove {value}", { value: String(port) })}
                onClick={() => onRemove(port)}
                className="inline-flex size-3.5 shrink-0 items-center justify-center rounded-full text-muted-foreground hover:bg-surface-raised hover:text-foreground"
              >
                <X aria-hidden="true" className="size-2.5" />
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="flex items-center gap-1">
        <input
          aria-label={t("Add localhost port")}
          placeholder={t("Port")}
          value={input}
          inputMode="numeric"
          autoComplete="off"
          onChange={(event) => setInput(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              submit();
            }
          }}
          className="h-6 w-24 rounded-sm border border-border bg-surface-raised px-1.5 font-mono text-[10px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
        />
        <button
          type="button"
          aria-label={`${t("Add")} ${t("Allowed localhost ports")}`}
          title={t("Add")}
          onClick={submit}
          className="inline-flex size-6 shrink-0 items-center justify-center rounded-sm border border-border text-muted-foreground hover:bg-surface-muted hover:text-foreground"
        >
          <Plus aria-hidden="true" className="size-3" />
        </button>
      </div>
    </fieldset>
  );
}

const DECISION_FIELDS = [
  { field: "default_read", label: "Default read" },
  { field: "default_execute", label: "Default execute" },
  { field: "default_download", label: "Default download" },
  { field: "default_upload", label: "Default upload" },
] as const;

const DECISIONS = ["allow", "ask", "deny"] as const;

/**
 * Visual policy editor for the project's isolated browser spaces. Edits URL
 * decisions, script evaluation, allow/block/dev origin lists and localhost
 * ports, and manages custom isolated spaces.
 */
export function BrowserPolicyDrawer({
  open,
  onClose,
  spaces,
  activeSpaceId,
  projectId,
  onSavePolicy,
  onCreateSpace,
  onDeleteSpace,
  browserClient = null,
  onSpaceUpdated,
}: BrowserPolicyDrawerProps) {
  const t = useT();
  const [activeTab, setActiveTab] = useState<BrowserPolicyDrawerTab>("policy");
  const [selectedSpaceId, setSelectedSpaceId] = useState<string | null>(null);
  const [draft, setDraft] = useState<BrowserPolicy | null>(null);
  const [newSpaceName, setNewSpaceName] = useState("");
  const [saving, setSaving] = useState(false);
  const [creating, setCreating] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const activeSpaceIdRef = useRef(activeSpaceId);
  activeSpaceIdRef.current = activeSpaceId;

  const scopedSpaces = useMemo(() => {
    if (!projectId) {
      return spaces;
    }
    const matching = spaces.filter(
      (space) => (space.project_id ?? null) === projectId,
    );
    return matching.length > 0 ? matching : spaces;
  }, [projectId, spaces]);

  const scopedSpacesRef = useRef(scopedSpaces);
  scopedSpacesRef.current = scopedSpaces;

  const selectedSpace =
    scopedSpaces.find((space) => space.space_id === selectedSpaceId) ??
    spaces.find((space) => space.space_id === selectedSpaceId) ??
    scopedSpaces[0] ??
    null;
  const selectedSpaceKey = selectedSpace?.space_id ?? null;
  const selectedPolicyRef = useRef(selectedSpace?.policy ?? null);
  selectedPolicyRef.current = selectedSpace?.policy ?? null;

  useEscapeDismiss(open, onClose);

  useEffect(() => {
    if (!open) {
      return;
    }
    const list = scopedSpacesRef.current;
    const preferred = activeSpaceIdRef.current;
    const next =
      list.find((space) => space.space_id === preferred) ?? list[0] ?? null;
    setSelectedSpaceId(next?.space_id ?? null);
    setActiveTab("policy");
    setNotice(null);
    setError(null);
  }, [open]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const policy = selectedPolicyRef.current;
    setDraft(
      policy
        ? {
            ...policy,
            allowed_origins: [...policy.allowed_origins],
            blocked_origins: [...policy.blocked_origins],
            trusted_dev_origins: [...policy.trusted_dev_origins],
            allowed_localhost_ports: [...policy.allowed_localhost_ports],
            rules: [...policy.rules],
          }
        : null,
    );
  }, [open, selectedSpaceKey]);

  useEffect(() => {
    if (!open || selectedSpaceId === null) {
      return;
    }
    if (spaces.some((space) => space.space_id === selectedSpaceId)) {
      return;
    }
    setSelectedSpaceId(
      activeSpaceId ?? scopedSpaces[0]?.space_id ?? spaces[0]?.space_id ?? null,
    );
  }, [activeSpaceId, open, scopedSpaces, selectedSpaceId, spaces]);

  if (!open) {
    return null;
  }

  const updateDraft = (patch: Partial<BrowserPolicy>) => {
    setDraft((current) => (current ? { ...current, ...patch } : current));
    setNotice(null);
  };

  const updateOrigins = (field: OriginField, next: string[]) => {
    updateDraft({ [field]: next });
  };

  const addOrigin = (field: OriginField, value: string) => {
    if (!draft || draft[field].includes(value)) {
      return;
    }
    updateOrigins(field, [...draft[field], value]);
  };

  const removeOrigin = (field: OriginField, value: string) => {
    if (!draft) {
      return;
    }
    updateOrigins(
      field,
      draft[field].filter((item) => item !== value),
    );
  };

  const handleSave = async () => {
    if (!selectedSpace || !draft || saving) {
      return;
    }
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      await onSavePolicy(selectedSpace.space_id, {
        ...draft,
        rules: [...selectedSpace.policy.rules],
        updated_at: selectedSpace.policy.updated_at,
      });
      setNotice(t("Policy saved"));
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : t("Failed to save policy"),
      );
    } finally {
      setSaving(false);
    }
  };

  const handleCreate = async (event: FormEvent) => {
    event.preventDefault();
    const name = newSpaceName.trim();
    if (!name || creating || !onCreateSpace) {
      return;
    }
    setCreating(true);
    setError(null);
    setNotice(null);
    try {
      await onCreateSpace(name, projectId);
      setNewSpaceName("");
      setNotice(t("Space created"));
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : t("Failed to create space"),
      );
    } finally {
      setCreating(false);
    }
  };

  const handleDelete = async (spaceId: string) => {
    if (!onDeleteSpace || deletingId !== null) {
      return;
    }
    setDeletingId(spaceId);
    setError(null);
    setNotice(null);
    try {
      await onDeleteSpace(spaceId);
      setNotice(t("Space deleted"));
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : t("Failed to delete space"),
      );
    } finally {
      setDeletingId(null);
    }
  };

  return (
    <>
      <div
        className="absolute inset-0 z-30 bg-scrim/40"
        aria-hidden="true"
        onClick={onClose}
      />
      <aside
        aria-label={t("Space policy & isolation")}
        data-testid="browser-policy-drawer"
        className="absolute inset-y-0 right-0 z-40 flex w-[min(480px,96%)] flex-col border-l border-border-strong bg-surface-raised shadow-2xl"
      >
        <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
          <ShieldCheck
            aria-hidden="true"
            className="size-4 shrink-0 text-success"
          />
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            {t("Space policy & isolation")}
          </h2>
          <button
            type="button"
            aria-label={t("Close space policy")}
            title={t("Close space policy")}
            onClick={onClose}
            className="inline-flex size-6 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground"
          >
            <X aria-hidden="true" className="size-3.5" />
          </button>
        </header>

        <div
          role="tablist"
          aria-label={t("Space settings tabs")}
          className="flex shrink-0 gap-1 border-b border-border px-2 py-1.5"
        >
          {DRAWER_TABS.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={activeTab === tab.id}
              data-testid={`browser-policy-tab-${tab.id}`}
              onClick={() => setActiveTab(tab.id)}
              className={cn(
                "rounded-md px-2 py-1 text-[11px] transition-colors",
                activeTab === tab.id
                  ? "bg-surface-muted font-medium text-foreground"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              {t(tab.label)}
            </button>
          ))}
        </div>

        <div className="chat-code-scroll flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto p-3 text-xs">
          {activeTab === "policy" ? (
            <>
              <section className="flex flex-col gap-1.5">
                <h3 className="text-[11px] font-semibold text-foreground">
                  {t("Project spaces")}
                </h3>
                <ul
                  aria-label={t("Project spaces")}
                  className="m-0 flex list-none flex-col gap-1 p-0"
                >
                  {scopedSpaces.map((space) => {
                    const selected = space.space_id === selectedSpace?.space_id;
                    const current = space.space_id === activeSpaceId;
                    return (
                      <li
                        key={space.space_id}
                        className={cn(
                          "flex items-center gap-1 rounded-md border px-1.5 py-1",
                          selected
                            ? "border-accent/50 bg-accent/10"
                            : "border-border bg-surface",
                        )}
                      >
                        <button
                          type="button"
                          aria-pressed={selected}
                          data-testid={`browser-policy-space-${space.space_id}`}
                          onClick={() => {
                            setSelectedSpaceId(space.space_id);
                            setNotice(null);
                            setError(null);
                          }}
                          className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                        >
                          <span className="min-w-0 flex-1 truncate text-[11px] font-medium text-foreground">
                            {space.name}
                          </span>
                          {current ? (
                            <Badge
                              tone="success"
                              className="shrink-0 px-1.5 py-0 text-[9px]"
                            >
                              {t("Current")}
                            </Badge>
                          ) : null}
                          <span className="shrink-0 font-mono text-[9px] text-muted-foreground">
                            {space.display_mode}
                          </span>
                        </button>
                        {!current && onDeleteSpace ? (
                          <button
                            type="button"
                            aria-label={t("Delete space {name}", {
                              name: space.name,
                            })}
                            title={t("Delete")}
                            disabled={deletingId === space.space_id}
                            onClick={() => void handleDelete(space.space_id)}
                            className="inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-danger-surface hover:text-danger disabled:opacity-40"
                          >
                            <Trash2 aria-hidden="true" className="size-3" />
                          </button>
                        ) : null}
                      </li>
                    );
                  })}
                </ul>

                {onCreateSpace ? (
                  <form
                    onSubmit={(event) => void handleCreate(event)}
                    className="flex items-center gap-1"
                  >
                    <input
                      aria-label={t("New Space name")}
                      placeholder={t("Space name")}
                      value={newSpaceName}
                      spellCheck={false}
                      autoComplete="off"
                      onChange={(event) => setNewSpaceName(event.target.value)}
                      className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface-raised px-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
                    />
                    <Button
                      type="submit"
                      size="sm"
                      variant="secondary"
                      disabled={!newSpaceName.trim() || creating}
                    >
                      <Plus aria-hidden="true" className="size-3" />
                      {t("Create isolated Space")}
                    </Button>
                  </form>
                ) : null}
              </section>

              {notice || error ? (
                <div
                  role={error ? "alert" : "status"}
                  className={cn(
                    "rounded-md border px-2 py-1.5 text-[11px]",
                    error
                      ? "border-danger/40 bg-danger-surface text-danger"
                      : "border-success/40 bg-success-surface text-success",
                  )}
                >
                  {error ?? notice}
                </div>
              ) : null}

              {selectedSpace && draft ? (
                <section
                  aria-label={t("Policy")}
                  data-testid="browser-policy-editor"
                  className="flex flex-col gap-2.5"
                >
                  <div className="flex items-center gap-2">
                    <h3 className="min-w-0 flex-1 truncate text-[11px] font-semibold text-foreground">
                      {selectedSpace.name}
                    </h3>
                    <span className="font-mono text-[9px] text-muted-foreground">
                      {selectedSpace.space_id}
                    </span>
                  </div>

                  <div className="grid grid-cols-2 gap-2">
                    {DECISION_FIELDS.map(({ field, label }) => (
                      <label
                        key={field}
                        className="flex flex-col gap-1 text-[10px] text-muted-foreground"
                      >
                        <span>{t(label)}</span>
                        <select
                          aria-label={t(label)}
                          data-testid={`browser-policy-${field}`}
                          value={
                            draft[field] === "unknown" ? "ask" : draft[field]
                          }
                          onChange={(event) =>
                            updateDraft({
                              [field]: event.target
                                .value as BrowserPolicy[typeof field],
                            })
                          }
                          className="h-7 rounded-md border border-border bg-surface-raised px-1.5 text-[11px] text-foreground outline-none focus:border-accent"
                        >
                          {DECISIONS.map((decision) => (
                            <option key={decision} value={decision}>
                              {t(
                                decision === "allow"
                                  ? "Allow"
                                  : decision === "ask"
                                    ? "Ask"
                                    : "Deny",
                              )}
                            </option>
                          ))}
                        </select>
                      </label>
                    ))}
                  </div>

                  <label className="flex items-center gap-2 rounded-md border border-border bg-surface px-2 py-1.5 text-[11px] text-foreground">
                    <input
                      type="checkbox"
                      data-testid="browser-policy-allow-script-evaluation"
                      aria-label={t("Allow script evaluation")}
                      checked={draft.allow_script_evaluation}
                      onChange={(event) =>
                        updateDraft({
                          allow_script_evaluation: event.target.checked,
                        })
                      }
                      className="size-3.5 accent-accent"
                    />
                    <span>{t("Allow script evaluation")}</span>
                  </label>

                  <StringListEditor
                    label={t("Allowed origins")}
                    values={draft.allowed_origins}
                    inputLabel={t("Add allowed origin")}
                    placeholder="https://example.com"
                    emptyLabel={t("No allowed origins yet.")}
                    onAdd={(value) => addOrigin("allowed_origins", value)}
                    onRemove={(value) => removeOrigin("allowed_origins", value)}
                  />
                  <StringListEditor
                    label={t("Blocked origins")}
                    values={draft.blocked_origins}
                    inputLabel={t("Add blocked origin")}
                    placeholder="https://blocked.example"
                    emptyLabel={t("No blocked origins yet.")}
                    onAdd={(value) => addOrigin("blocked_origins", value)}
                    onRemove={(value) => removeOrigin("blocked_origins", value)}
                  />
                  <StringListEditor
                    label={t("Trusted dev origins")}
                    values={draft.trusted_dev_origins}
                    inputLabel={t("Add trusted dev origin")}
                    placeholder="http://localhost:3000"
                    emptyLabel={t("No trusted dev origins yet.")}
                    onAdd={(value) => addOrigin("trusted_dev_origins", value)}
                    onRemove={(value) =>
                      removeOrigin("trusted_dev_origins", value)
                    }
                  />
                  <PortListEditor
                    values={draft.allowed_localhost_ports}
                    onAdd={(port) => {
                      if (!draft.allowed_localhost_ports.includes(port)) {
                        updateDraft({
                          allowed_localhost_ports: [
                            ...draft.allowed_localhost_ports,
                            port,
                          ],
                        });
                      }
                    }}
                    onRemove={(port) =>
                      updateDraft({
                        allowed_localhost_ports:
                          draft.allowed_localhost_ports.filter(
                            (item) => item !== port,
                          ),
                      })
                    }
                  />

                  <div className="flex items-center justify-end gap-2 border-t border-border pt-2">
                    <Button
                      size="sm"
                      data-testid="browser-policy-save"
                      disabled={saving}
                      onClick={() => void handleSave()}
                    >
                      {saving ? t("Saving…") : t("Save policy")}
                    </Button>
                  </div>
                </section>
              ) : (
                <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground">
                  {t("No browser space available yet.")}
                </p>
              )}
            </>
          ) : selectedSpace ? (
            <BrowserSpaceAdvancedTabs
              key={`${selectedSpace.space_id}-${activeTab}`}
              tab={activeTab}
              space={selectedSpace}
              browserClient={browserClient}
              onSpaceUpdated={onSpaceUpdated}
            />
          ) : (
            <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground">
              {t("No browser space available yet.")}
            </p>
          )}
        </div>
      </aside>
    </>
  );
}
