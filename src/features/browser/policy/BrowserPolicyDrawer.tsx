import type { BrowserClient } from "@braid/client-runtime";
import type { BrowserSpace } from "@braid/protocol-ts";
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

type BrowserPolicyDrawerTab = "spaces" | BrowserSpaceAdvancedTab;

const DRAWER_TABS: Array<{ id: BrowserPolicyDrawerTab; label: string }> = [
  { id: "spaces", label: "Spaces" },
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
  onCreateSpace?: (
    name: string,
    projectId: string | null,
  ) => Promise<void> | void;
  onDeleteSpace?: (spaceId: string) => Promise<void> | void;
  browserClient?: BrowserClient | null;
  onSpaceUpdated?: (space: BrowserSpace) => void;
};

/**
 * Settings drawer for the project's isolated browser spaces. Manages custom
 * isolated spaces and their identity, cookies, extensions and saved passwords.
 */
export function BrowserPolicyDrawer({
  open,
  onClose,
  spaces,
  activeSpaceId,
  projectId,
  onCreateSpace,
  onDeleteSpace,
  browserClient = null,
  onSpaceUpdated,
}: BrowserPolicyDrawerProps) {
  const t = useT();
  const [activeTab, setActiveTab] = useState<BrowserPolicyDrawerTab>("spaces");
  const [selectedSpaceId, setSelectedSpaceId] = useState<string | null>(null);
  const [newSpaceName, setNewSpaceName] = useState("");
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
    setActiveTab("spaces");
    setNotice(null);
    setError(null);
  }, [open]);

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
        aria-label={t("Browser spaces & isolation")}
        data-testid="browser-policy-drawer"
        className="absolute inset-y-0 right-0 z-40 flex w-[min(480px,96%)] flex-col border-l border-border-strong bg-surface-raised shadow-2xl"
      >
        <header className="flex shrink-0 items-center gap-2 border-b border-border px-3 py-2">
          <ShieldCheck
            aria-hidden="true"
            className="size-4 shrink-0 text-success"
          />
          <h2 className="min-w-0 flex-1 truncate text-sm font-semibold text-foreground">
            {t("Browser spaces & isolation")}
          </h2>
          <button
            type="button"
            aria-label={t("Close space settings")}
            title={t("Close space settings")}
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
          {activeTab === "spaces" ? (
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

              {!selectedSpace ? (
                <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground">
                  {t("No browser space available yet.")}
                </p>
              ) : null}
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
