import type { HostCapabilities } from "@braid/protocol-ts";
import { type KeyboardEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { failureOr } from "@/lib/errors";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  RemoteDirectoryBrowser,
  type RemoteFsListing,
} from "./RemoteDirectoryBrowser";

export type NewProjectDialogProps = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Registers an existing directory; resolves with the created project. */
  onCreate: (request: { name: string; root_path: string }) => Promise<unknown>;
  /** Loads host project defaults; a rejection means the host cannot initialize projects. */
  onLoadDefaults?: () => Promise<{ default_projects_dir: string | null }>;
  /** Creates and registers a new local Git project; resolves with the created project. */
  onInitProject?: (request: {
    name: string;
    parent_dir?: string;
    default_branch?: string;
  }) => Promise<unknown>;
  /** Present only on a local desktop host; opens the native directory picker. */
  pickDirectory?: () => Promise<string | null>;
  capabilities?: HostCapabilities;
  remoteFs?: RemoteFsListing;
};

type View = "sources" | "create" | "local-folder";

type DefaultsState =
  | { kind: "idle" }
  | { kind: "loading" }
  | { kind: "ready" }
  | { kind: "unsupported" };

type SourceOption = {
  id: "new-project" | "local-folder";
  label: string;
};

const SOURCE_OPTIONS: SourceOption[] = [
  { id: "new-project", label: "New project" },
  { id: "local-folder", label: "Local folder" },
];

const KEYBOARD_HINTS = [
  "↑ ↓ Navigate",
  "Enter Select",
  "Backspace Back",
  "Esc Close",
] as const;

const SOURCES_LIST_ID = "add-project-sources";
const UNSUPPORTED_NOTICE =
  "New project creation is not supported on this host.";

/** Last path segment of a directory, used as the derived project name. */
function lastPathSegment(value: string): string {
  return (
    value
      .replace(/[\\/]+$/, "")
      .split(/[\\/]/)
      .filter(Boolean)
      .pop() ?? ""
  );
}

/** Trims a parent directory and drops trailing separators for a clean join. */
function normalizeParent(value: string): string {
  return value.trim().replace(/[\\/]+$/, "");
}

/** Whether a value is one valid path segment suitable as a project name. */
function isValidProjectName(value: string): boolean {
  if (value.length === 0 || value.length > 128) {
    return false;
  }
  if (value === "." || value === "..") {
    return false;
  }
  if (/[\\/]/.test(value)) {
    return false;
  }
  for (const character of value) {
    const code = character.codePointAt(0) ?? 0;
    if (code < 0x20 || code === 0x7f) {
      return false;
    }
  }
  return true;
}

/** Human-readable text for a rejected project request. */
/** Option element id for the sources combobox active descendant. */
function sourceOptionId(option: SourceOption): string {
  return `add-project-source-${option.id}`;
}

/**
 * Unified Add Project dialog. A single centered modal moves between the
 * `sources` palette, the `create` view that initializes a new local Git
 * project, and the `local-folder` view that registers an existing directory.
 * On a local desktop host the native picker short-circuits the folder view;
 * otherwise a typed path and the host's directory browser stay available.
 */
export function NewProjectDialog({
  open,
  onOpenChange,
  onCreate,
  onLoadDefaults,
  onInitProject,
  pickDirectory,
  remoteFs,
}: NewProjectDialogProps) {
  const t = useT();
  const [view, setView] = useState<View>("sources");
  const [query, setQuery] = useState("");
  const [highlighted, setHighlighted] = useState(0);
  const [name, setName] = useState("");
  const [parent, setParent] = useState("");
  const [parentEditing, setParentEditing] = useState(false);
  const [parentBrowsing, setParentBrowsing] = useState(false);
  const [path, setPath] = useState("");
  const [browsing, setBrowsing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [defaults, setDefaults] = useState<DefaultsState>({ kind: "idle" });

  // Closing returns the modal to its Sources entry and drops the transient
  // create draft; the typed existing-folder path survives so a reopened
  // registration keeps the operator's draft.
  useEffect(() => {
    if (open) {
      return;
    }
    setView("sources");
    setQuery("");
    setHighlighted(0);
    setName("");
    setParent("");
    setParentEditing(false);
    setParentBrowsing(false);
    setBrowsing(false);
    setBusy(false);
    setError(null);
    setDefaults({ kind: "idle" });
  }, [open]);

  const typedName = name.trim();
  const parentDir = normalizeParent(parent);
  const validName = isValidProjectName(typedName);

  const probeDefaults = async () => {
    if (!onLoadDefaults) {
      setDefaults({ kind: "unsupported" });
      return;
    }
    setDefaults({ kind: "loading" });
    try {
      const result = await onLoadDefaults();
      setParent(result.default_projects_dir ?? "");
      setParentEditing(false);
      setDefaults({ kind: "ready" });
    } catch {
      setDefaults({ kind: "unsupported" });
    }
  };

  const enterSources = () => {
    setView("sources");
    setError(null);
  };

  const enterCreate = () => {
    setView("create");
    setError(null);
    if (defaults.kind === "idle") {
      void probeDefaults();
    }
  };

  const chooseParent = async () => {
    if (!pickDirectory || busy) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const selected = await pickDirectory();
      if (selected) {
        setParent(selected);
      }
    } catch (cause) {
      setError(failureOr(cause, t("Could not create the project.")));
    } finally {
      setBusy(false);
    }
  };

  const activateLocalFolder = async () => {
    if (busy) {
      return;
    }
    if (!pickDirectory) {
      setView("local-folder");
      setError(null);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const chosen = await pickDirectory();
      if (!chosen) {
        return;
      }
      const derived = lastPathSegment(chosen);
      if (!derived) {
        setError(t("Choose a directory that has a name."));
        return;
      }
      await onCreate({ name: derived, root_path: chosen });
      setName("");
      onOpenChange(false);
    } catch (cause) {
      setError(failureOr(cause, t("Could not create the project.")));
    } finally {
      setBusy(false);
    }
  };

  const activateSource = (option: SourceOption) => {
    if (busy) {
      return;
    }
    if (option.id === "new-project") {
      enterCreate();
    } else {
      void activateLocalFolder();
    }
  };

  const canCreate =
    defaults.kind === "ready" &&
    !busy &&
    onInitProject !== undefined &&
    validName &&
    parentDir.length > 0;

  const submitCreate = async () => {
    if (!canCreate || !onInitProject) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onInitProject({ name: typedName, parent_dir: parentDir });
      setName("");
      onOpenChange(false);
    } catch (cause) {
      setError(failureOr(cause, t("Could not create the project.")));
    } finally {
      setBusy(false);
    }
  };

  const existingName = lastPathSegment(path.trim());
  const canCreateExisting =
    !busy && path.trim().length > 0 && existingName.length > 0;

  const submitExisting = async () => {
    const rootPath = path.trim();
    if (!canCreateExisting) {
      if (rootPath.length === 0) {
        setError(t("Enter a directory path."));
      } else {
        setError(t("Choose a directory that has a name."));
      }
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onCreate({ name: existingName, root_path: rootPath });
      onOpenChange(false);
    } catch (cause) {
      setError(failureOr(cause, t("Could not create the project.")));
    } finally {
      setBusy(false);
    }
  };

  const normalizedQuery = query.trim().toLowerCase();
  const visibleSources = SOURCE_OPTIONS.filter((option) =>
    t(option.label).toLowerCase().includes(normalizedQuery),
  );
  const activeIndex =
    visibleSources.length === 0
      ? -1
      : Math.min(highlighted, visibleSources.length - 1);
  const activeSource = activeIndex >= 0 ? visibleSources[activeIndex] : null;

  const moveHighlight = (delta: number) => {
    if (visibleSources.length === 0) {
      return;
    }
    setHighlighted(
      (current) =>
        (Math.min(current, visibleSources.length - 1) +
          delta +
          visibleSources.length) %
        visibleSources.length,
    );
  };

  const onSourceKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveHighlight(1);
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      moveHighlight(-1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      if (activeSource) {
        activateSource(activeSource);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      onOpenChange(false);
    }
  };

  const onNameKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      void submitCreate();
      return;
    }
    if (event.key === "Backspace" && event.currentTarget.value.length === 0) {
      event.preventDefault();
      enterSources();
    }
  };

  const preview =
    defaults.kind === "loading"
      ? t("Loading project defaults…")
      : defaults.kind === "ready"
        ? parentDir.length === 0
          ? t("Choose a parent directory to continue.")
          : typedName.length === 0
            ? t("Goes in {parent}", { parent: parentDir })
            : t("Creates {parent}/{name}", {
                parent: parentDir,
                name: typedName,
              })
        : null;

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => onOpenChange(next)}
      title={t("Add project")}
      className="w-[min(34rem,92vw)]"
    >
      {view === "sources" ? (
        <div className="flex flex-col gap-2">
          <Input
            role="combobox"
            aria-label={t("Search sources")}
            placeholder={t("Search...")}
            aria-autocomplete="list"
            aria-expanded
            aria-controls={SOURCES_LIST_ID}
            aria-activedescendant={
              activeSource ? sourceOptionId(activeSource) : undefined
            }
            autoComplete="off"
            spellCheck={false}
            autoFocus
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setHighlighted(0);
            }}
            onKeyDown={onSourceKeyDown}
          />
          <div
            id={SOURCES_LIST_ID}
            role="listbox"
            aria-label={t("Sources")}
            className="max-h-[50vh] overflow-y-auto"
          >
            {visibleSources.map((option, index) => (
              <button
                key={option.id}
                id={sourceOptionId(option)}
                type="button"
                role="option"
                aria-selected={index === activeIndex}
                tabIndex={-1}
                className={cn(
                  "block w-full cursor-pointer rounded-md px-2 py-1.5 text-left text-sm text-foreground",
                  index === activeIndex
                    ? "bg-surface-muted"
                    : "hover:bg-surface-muted",
                )}
                onMouseMove={() => setHighlighted(index)}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => activateSource(option)}
              >
                {t(option.label)}
              </button>
            ))}
            {visibleSources.length === 0 ? (
              <p className="px-2 py-3 text-sm text-muted-foreground">
                {t("No results")}
              </p>
            ) : null}
          </div>
        </div>
      ) : null}

      {view === "create" ? (
        <div className="flex flex-col gap-2">
          {defaults.kind === "unsupported" ? (
            <p
              role="status"
              className="rounded-md border border-warning/40 bg-warning-surface px-2 py-1 text-xs text-warning"
            >
              {t(UNSUPPORTED_NOTICE)}
            </p>
          ) : null}
          <h3 className="text-sm font-semibold text-foreground">
            {typedName || t("New project")}
          </h3>
          <label
            className="text-xs text-muted-foreground"
            htmlFor="add-project-name"
          >
            {t("Project name")}
          </label>
          <Input
            id="add-project-name"
            value={name}
            autoFocus
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => {
              setName(event.target.value);
              setError(null);
            }}
            onKeyDown={onNameKeyDown}
          />
          {preview ? (
            <p className="text-xs text-muted-foreground">{preview}</p>
          ) : null}
          <div className="flex flex-wrap gap-2">
            <Button onClick={() => void submitCreate()} disabled={!canCreate}>
              {t("Create")}
            </Button>
            <Button
              variant="outline"
              disabled={busy}
              onClick={() => {
                setParentEditing((current) => !current);
                setParentBrowsing(false);
              }}
            >
              {t("Change parent directory")}
            </Button>
            <Button variant="ghost" disabled={busy} onClick={enterSources}>
              {t("Back to sources")}
            </Button>
          </div>
          {parentEditing ? (
            <div className="flex flex-col gap-1">
              <label
                className="text-xs text-muted-foreground"
                htmlFor="add-project-parent"
              >
                {t("Parent directory")}
              </label>
              <div className="flex gap-1">
                <Input
                  id="add-project-parent"
                  value={parent}
                  autoComplete="off"
                  spellCheck={false}
                  onChange={(event) => {
                    setParent(event.target.value);
                    setError(null);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      void submitCreate();
                    }
                  }}
                />
                {pickDirectory ? (
                  <Button
                    variant="outline"
                    disabled={busy}
                    onClick={() => void chooseParent()}
                  >
                    {t("Browse")}
                  </Button>
                ) : remoteFs ? (
                  <Button
                    variant="outline"
                    disabled={busy}
                    onClick={() => setParentBrowsing(true)}
                  >
                    {t("Browse")}
                  </Button>
                ) : null}
              </div>
              {parentBrowsing && remoteFs ? (
                <RemoteDirectoryBrowser
                  http={remoteFs}
                  onSelect={(selected) => {
                    setParent(selected);
                    setParentBrowsing(false);
                  }}
                  onClose={() => setParentBrowsing(false)}
                />
              ) : null}
            </div>
          ) : null}
          <fieldset
            aria-label={t("Options")}
            className="flex flex-col gap-1 rounded-md border border-border p-2"
          >
            <legend className="px-1 text-[11px] font-medium tracking-wide text-muted-foreground uppercase">
              {t("Options")}
            </legend>
            <Button
              variant="ghost"
              size="sm"
              disabled={busy}
              onClick={() => {
                setView("local-folder");
                setError(null);
              }}
            >
              {t("Add existing project")}
            </Button>
          </fieldset>
          {error ? (
            <p className="text-xs text-danger" role="alert">
              {error}
            </p>
          ) : null}
        </div>
      ) : null}

      {view === "local-folder" ? (
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-semibold text-foreground">
            {t("Add existing project")}
          </h3>
          <label
            className="text-xs text-muted-foreground"
            htmlFor="add-project-path"
          >
            {t("Directory path")}
          </label>
          <div className="flex gap-1">
            <Input
              id="add-project-path"
              value={path}
              autoComplete="off"
              onChange={(event) => {
                setPath(event.target.value);
                setError(null);
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  void submitExisting();
                }
              }}
            />
            {remoteFs ? (
              <Button
                variant="outline"
                disabled={busy}
                onClick={() => setBrowsing(true)}
              >
                {t("Browse")}
              </Button>
            ) : null}
          </div>
          {browsing && remoteFs ? (
            <RemoteDirectoryBrowser
              http={remoteFs}
              onSelect={(selected) => {
                setPath(selected);
                setBrowsing(false);
              }}
              onClose={() => setBrowsing(false)}
            />
          ) : null}
          {error ? (
            <p className="text-xs text-danger" role="alert">
              {error}
            </p>
          ) : null}
          <div className="flex flex-wrap gap-2">
            <Button variant="ghost" disabled={busy} onClick={enterSources}>
              {t("Back to sources")}
            </Button>
            <Button
              disabled={!canCreateExisting}
              onClick={() => void submitExisting()}
            >
              {t("Create project")}
            </Button>
          </div>
        </div>
      ) : null}

      <div className="mt-3 flex flex-wrap gap-3 border-t border-border pt-2 text-[11px] text-muted-foreground">
        {KEYBOARD_HINTS.map((hint) => (
          <kbd key={hint} className="font-sans">
            {t(hint)}
          </kbd>
        ))}
      </div>
    </Dialog>
  );
}
