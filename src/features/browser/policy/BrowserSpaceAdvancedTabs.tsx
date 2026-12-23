import type { BrowserClient } from "@braid/client-runtime";
import type {
  BrowserCookieImportResponse,
  BrowserCookieInput,
  BrowserExtensionEntry,
  BrowserPasswordSummary,
  BrowserSpace,
} from "@braid/protocol-ts";
import { Trash2 } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type BrowserSpaceAdvancedTab = "identity" | "extensions" | "passwords";

export type BrowserSpaceAdvancedTabsProps = {
  tab: BrowserSpaceAdvancedTab;
  space: BrowserSpace;
  browserClient?: BrowserClient | null;
  onSpaceUpdated?: (space: BrowserSpace) => void;
};

type ProfileScopeChoice = "shared" | "per_project" | "per_thread";
type UserAgentModeChoice = "native" | "clean";

function errorText(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function profileScopeOf(space: BrowserSpace): ProfileScopeChoice {
  const scope = space.profile_scope;
  return scope === "per_project" || scope === "per_thread" ? scope : "shared";
}

function userAgentModeOf(space: BrowserSpace): UserAgentModeChoice {
  return space.user_agent_mode === "clean" ? "clean" : "native";
}

function SpaceHeader({ space }: { space: BrowserSpace }) {
  return (
    <div className="flex items-center gap-2">
      <h3 className="min-w-0 flex-1 truncate text-[11px] font-semibold text-foreground">
        {space.name}
      </h3>
      <span className="font-mono text-[9px] text-muted-foreground">
        {space.space_id}
      </span>
    </div>
  );
}

type PanelProps = {
  space: BrowserSpace;
  browserClient: BrowserClient;
  onSpaceUpdated?: (space: BrowserSpace) => void;
};

function IdentityCookiesPanel({
  space,
  browserClient,
  onSpaceUpdated,
}: PanelProps) {
  const t = useT();
  const [profileScope, setProfileScope] = useState<ProfileScopeChoice>(() =>
    profileScopeOf(space),
  );
  const [userAgentMode, setUserAgentMode] = useState<UserAgentModeChoice>(() =>
    userAgentModeOf(space),
  );
  const [savingIdentity, setSavingIdentity] = useState(false);
  const [identityError, setIdentityError] = useState<string | null>(null);
  const [identityNotice, setIdentityNotice] = useState<string | null>(null);
  const [cookieJson, setCookieJson] = useState("");
  const [importing, setImporting] = useState(false);
  const [importResult, setImportResult] =
    useState<BrowserCookieImportResponse | null>(null);
  const [cookieError, setCookieError] = useState<string | null>(null);
  const [clearDomain, setClearDomain] = useState("");
  const [clearing, setClearing] = useState(false);
  const [cookieNotice, setCookieNotice] = useState<string | null>(null);

  useEffect(() => {
    setProfileScope(profileScopeOf(space));
    setUserAgentMode(userAgentModeOf(space));
  }, [space.profile_scope, space.user_agent_mode]);

  useEffect(() => {
    setIdentityError(null);
    setIdentityNotice(null);
    setCookieJson("");
    setImportResult(null);
    setCookieError(null);
    setClearDomain("");
    setCookieNotice(null);
  }, [space.space_id]);

  const handleSaveIdentity = async (event: FormEvent) => {
    event.preventDefault();
    if (savingIdentity) {
      return;
    }
    setSavingIdentity(true);
    setIdentityError(null);
    setIdentityNotice(null);
    try {
      const updated = await browserClient.updateSpaceIdentity(space.space_id, {
        profile_scope: profileScope,
        user_agent_mode: userAgentMode,
      });
      onSpaceUpdated?.(updated);
      setIdentityNotice(t("Identity saved"));
    } catch (failure) {
      setIdentityError(errorText(failure, t("Failed to save identity")));
    } finally {
      setSavingIdentity(false);
    }
  };

  const handleImportCookies = async (event: FormEvent) => {
    event.preventDefault();
    if (importing) {
      return;
    }
    setCookieError(null);
    setCookieNotice(null);
    let parsed: unknown;
    try {
      parsed = JSON.parse(cookieJson);
    } catch {
      setCookieError(t("Cookie JSON is not valid JSON."));
      return;
    }
    if (!Array.isArray(parsed)) {
      setCookieError(t("Cookie JSON must be an array."));
      return;
    }
    setImporting(true);
    try {
      const response = await browserClient.importCookies(space.space_id, {
        cookies: parsed as BrowserCookieInput[],
      });
      setImportResult(response);
      setCookieNotice(t("Cookies imported"));
    } catch (failure) {
      setCookieError(errorText(failure, t("Failed to import cookies")));
    } finally {
      setImporting(false);
    }
  };

  const handleClearCookies = async () => {
    if (clearing) {
      return;
    }
    setClearing(true);
    setCookieError(null);
    setCookieNotice(null);
    try {
      const domain = clearDomain.trim();
      await browserClient.clearCookies(space.space_id, domain || undefined);
      setClearDomain("");
      setCookieNotice(t("Cookies cleared"));
    } catch (failure) {
      setCookieError(errorText(failure, t("Failed to clear cookies")));
    } finally {
      setClearing(false);
    }
  };

  return (
    <section
      aria-label={t("Identity & Cookies")}
      data-testid="browser-identity-panel"
      className="flex flex-col gap-3"
    >
      <SpaceHeader space={space} />

      <form
        onSubmit={(event) => void handleSaveIdentity(event)}
        className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-2"
      >
        <h4 className="text-[11px] font-semibold text-foreground">
          {t("Identity")}
        </h4>
        <div className="grid grid-cols-2 gap-2">
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Profile scope")}</span>
            <select
              aria-label={t("Profile scope")}
              data-testid="browser-identity-profile-scope"
              value={profileScope}
              onChange={(event) =>
                setProfileScope(event.target.value as ProfileScopeChoice)
              }
              className="h-7 rounded-md border border-border bg-surface-raised px-1.5 text-[11px] text-foreground outline-none focus:border-accent"
            >
              <option value="shared">{t("Shared")}</option>
              <option value="per_project">{t("Per Project")}</option>
              <option value="per_thread">{t("Per Thread")}</option>
            </select>
          </label>
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("User-Agent mode")}</span>
            <select
              aria-label={t("User-Agent mode")}
              data-testid="browser-identity-user-agent-mode"
              value={userAgentMode}
              onChange={(event) =>
                setUserAgentMode(event.target.value as UserAgentModeChoice)
              }
              className="h-7 rounded-md border border-border bg-surface-raised px-1.5 text-[11px] text-foreground outline-none focus:border-accent"
            >
              <option value="native">{t("Native")}</option>
              <option value="clean">{t("Clean")}</option>
            </select>
          </label>
        </div>
        {identityError || identityNotice ? (
          <div
            role={identityError ? "alert" : "status"}
            className={cn(
              "rounded-md border px-2 py-1.5 text-[11px]",
              identityError
                ? "border-danger/40 bg-danger-surface text-danger"
                : "border-success/40 bg-success-surface text-success",
            )}
          >
            {identityError ?? identityNotice}
          </div>
        ) : null}
        <div className="flex justify-end">
          <Button
            type="submit"
            size="sm"
            data-testid="browser-identity-save"
            disabled={savingIdentity}
          >
            {savingIdentity ? t("Saving…") : t("Save identity")}
          </Button>
        </div>
      </form>

      <div className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-2">
        <h4 className="text-[11px] font-semibold text-foreground">
          {t("Cookies")}
        </h4>
        <form
          onSubmit={(event) => void handleImportCookies(event)}
          className="flex flex-col gap-1.5"
        >
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Cookie JSON")}</span>
            <textarea
              aria-label={t("Cookie JSON")}
              data-testid="browser-cookies-import-input"
              value={cookieJson}
              rows={4}
              spellCheck={false}
              placeholder={t("Paste a JSON array of cookies")}
              onChange={(event) => setCookieJson(event.target.value)}
              className="chat-code-scroll resize-y rounded-md border border-border bg-surface-raised px-2 py-1 font-mono text-[10px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
          <div className="flex justify-end">
            <Button
              type="submit"
              size="sm"
              variant="secondary"
              disabled={importing || !cookieJson.trim()}
            >
              {importing ? t("Importing…") : t("Import cookies")}
            </Button>
          </div>
        </form>

        {importResult ? (
          <div
            data-testid="browser-cookies-import-result"
            className="flex flex-col gap-1 rounded-md border border-border bg-surface-muted px-2 py-1.5 text-[11px] text-foreground"
          >
            <span>
              {t("Imported {imported} · Skipped {skipped}", {
                imported: importResult.imported_count,
                skipped: importResult.skipped_count,
              })}
            </span>
            {importResult.warnings.length > 0 ? (
              <ul className="m-0 flex list-disc flex-col gap-0.5 pl-4 text-[10px] text-warning">
                {importResult.warnings.map((warning, index) => (
                  <li key={`${index}-${warning}`}>{warning}</li>
                ))}
              </ul>
            ) : null}
          </div>
        ) : null}

        <div className="flex items-end gap-1 border-t border-border pt-2">
          <label className="flex min-w-0 flex-1 flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Cookie domain (optional)")}</span>
            <input
              aria-label={t("Cookie domain (optional)")}
              data-testid="browser-cookies-clear-domain"
              value={clearDomain}
              spellCheck={false}
              autoComplete="off"
              placeholder={t("example.com")}
              onChange={(event) => setClearDomain(event.target.value)}
              className="h-7 min-w-0 flex-1 rounded-md border border-border bg-surface-raised px-2 font-mono text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
          <Button
            type="button"
            size="sm"
            variant="secondary"
            disabled={clearing}
            onClick={() => void handleClearCookies()}
          >
            {clearing ? t("Clearing…") : t("Clear cookies")}
          </Button>
        </div>

        {cookieError || cookieNotice ? (
          <div
            role={cookieError ? "alert" : "status"}
            className={cn(
              "rounded-md border px-2 py-1.5 text-[11px]",
              cookieError
                ? "border-danger/40 bg-danger-surface text-danger"
                : "border-success/40 bg-success-surface text-success",
            )}
          >
            {cookieError ?? cookieNotice}
          </div>
        ) : null}
      </div>
    </section>
  );
}

function ExtensionsPanel({
  space,
  browserClient,
}: {
  space: BrowserSpace;
  browserClient: BrowserClient;
}) {
  const t = useT();
  const [extensions, setExtensions] = useState<BrowserExtensionEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [extensionPath, setExtensionPath] = useState("");
  const [loadingPath, setLoadingPath] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    setExtensions([]);
    setExtensionPath("");
    setError(null);
    setNotice(null);
    setLoading(true);
    const load = async () => {
      try {
        const entries = await browserClient.listExtensions(space.space_id);
        if (active) {
          setExtensions(entries);
        }
      } catch (failure) {
        if (active) {
          setError(errorText(failure, t("Failed to load extensions")));
        }
      } finally {
        if (active) {
          setLoading(false);
        }
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [browserClient, space.space_id, t]);

  useEffect(() => {
    setExtensionPath("");
    setError(null);
    setNotice(null);
  }, [space.space_id]);

  const handleLoadExtension = async (event: FormEvent) => {
    event.preventDefault();
    const path = extensionPath.trim();
    if (!path || loadingPath) {
      return;
    }
    setLoadingPath(true);
    setError(null);
    setNotice(null);
    try {
      const loaded = await browserClient.loadExtension(space.space_id, path);
      setExtensions((current) =>
        current.some((item) => item.extension_id === loaded.extension_id)
          ? current.map((item) =>
              item.extension_id === loaded.extension_id ? loaded : item,
            )
          : [...current, loaded],
      );
      setExtensionPath("");
      setNotice(t("Extension loaded"));
    } catch (failure) {
      setError(errorText(failure, t("Failed to load extension")));
    } finally {
      setLoadingPath(false);
    }
  };

  const handleToggleExtension = async (entry: BrowserExtensionEntry) => {
    if (busyId) {
      return;
    }
    setBusyId(entry.extension_id);
    setError(null);
    setNotice(null);
    try {
      const updated = await browserClient.toggleExtension(
        space.space_id,
        entry.extension_id,
        !entry.enabled,
      );
      setExtensions((current) =>
        current.map((item) =>
          item.extension_id === updated.extension_id ? updated : item,
        ),
      );
    } catch (failure) {
      setError(errorText(failure, t("Failed to toggle extension")));
    } finally {
      setBusyId((current) => (current === entry.extension_id ? null : current));
    }
  };

  const handleRemoveExtension = async (entry: BrowserExtensionEntry) => {
    if (busyId) {
      return;
    }
    setBusyId(entry.extension_id);
    setError(null);
    setNotice(null);
    try {
      await browserClient.removeExtension(space.space_id, entry.extension_id);
      setExtensions((current) =>
        current.filter((item) => item.extension_id !== entry.extension_id),
      );
    } catch (failure) {
      setError(errorText(failure, t("Failed to remove extension")));
    } finally {
      setBusyId((current) => (current === entry.extension_id ? null : current));
    }
  };

  return (
    <section
      aria-label={t("Extensions")}
      data-testid="browser-extensions-panel"
      className="flex flex-col gap-3"
    >
      <SpaceHeader space={space} />

      <form
        onSubmit={(event) => void handleLoadExtension(event)}
        className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2"
      >
        <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
          <span>{t("Extension path")}</span>
          <input
            aria-label={t("Extension path")}
            data-testid="browser-extension-path"
            value={extensionPath}
            spellCheck={false}
            autoComplete="off"
            placeholder={t("Path to unpacked MV3 extension")}
            onChange={(event) => setExtensionPath(event.target.value)}
            className="h-7 rounded-md border border-border bg-surface-raised px-2 font-mono text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
          />
        </label>
        <div className="flex justify-end">
          <Button
            type="submit"
            size="sm"
            disabled={loadingPath || !extensionPath.trim()}
          >
            {loadingPath ? t("Loading…") : t("Load unpacked")}
          </Button>
        </div>
      </form>

      {error || notice ? (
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

      {loading ? (
        <p className="text-[11px] text-muted-foreground">
          {t("Loading extensions…")}
        </p>
      ) : extensions.length === 0 ? (
        <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground">
          {t("No extensions loaded yet.")}
        </p>
      ) : (
        <ul
          aria-label={t("Extensions")}
          className="m-0 flex list-none flex-col gap-1.5 p-0"
        >
          {extensions.map((entry) => {
            const busy = busyId === entry.extension_id;
            return (
              <li
                key={entry.extension_id}
                data-testid={`browser-extension-${entry.extension_id}`}
                className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2"
              >
                <div className="flex items-center gap-2">
                  <span className="min-w-0 flex-1 truncate text-[11px] font-medium text-foreground">
                    {entry.name}
                  </span>
                  <span className="shrink-0 font-mono text-[9px] text-muted-foreground">
                    v{entry.version}
                  </span>
                  <label className="inline-flex shrink-0 items-center gap-1 text-[10px] text-muted-foreground">
                    <input
                      type="checkbox"
                      role="switch"
                      aria-checked={entry.enabled}
                      aria-label={t("Toggle extension {name}", {
                        name: entry.name,
                      })}
                      checked={entry.enabled}
                      disabled={busy}
                      onChange={() => void handleToggleExtension(entry)}
                      className="size-3.5 accent-accent"
                    />
                    <span>{entry.enabled ? t("Enabled") : t("Disabled")}</span>
                  </label>
                  <button
                    type="button"
                    aria-label={t("Remove extension {name}", {
                      name: entry.name,
                    })}
                    title={t("Remove")}
                    disabled={busy}
                    onClick={() => void handleRemoveExtension(entry)}
                    className="inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-danger-surface hover:text-danger disabled:opacity-40"
                  >
                    <Trash2 aria-hidden="true" className="size-3" />
                  </button>
                </div>
                <code
                  className="truncate font-mono text-[10px] text-muted-foreground"
                  title={entry.path}
                >
                  {entry.path}
                </code>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

function PasswordsPanel({
  space,
  browserClient,
}: {
  space: BrowserSpace;
  browserClient: BrowserClient;
}) {
  const t = useT();
  const [passwords, setPasswords] = useState<BrowserPasswordSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [origin, setOrigin] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [note, setNote] = useState("");
  const [saving, setSaving] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [revealed, setRevealed] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    setPasswords([]);
    setRevealed({});
    setError(null);
    setNotice(null);
    setLoading(true);
    const load = async () => {
      try {
        const entries = await browserClient.listPasswords(space.space_id);
        if (active) {
          setPasswords(entries);
        }
      } catch (failure) {
        if (active) {
          setError(errorText(failure, t("Failed to load passwords")));
        }
      } finally {
        if (active) {
          setLoading(false);
        }
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, [browserClient, space.space_id, t]);

  useEffect(() => {
    setOrigin("");
    setUsername("");
    setPassword("");
    setNote("");
    setRevealed({});
    setError(null);
    setNotice(null);
  }, [space.space_id]);

  const handleSavePassword = async (event: FormEvent) => {
    event.preventDefault();
    const trimmedOrigin = origin.trim();
    const trimmedUsername = username.trim();
    if (!trimmedOrigin || !trimmedUsername || !password || saving) {
      return;
    }
    setSaving(true);
    setError(null);
    setNotice(null);
    try {
      await browserClient.savePassword(space.space_id, {
        origin: trimmedOrigin,
        username: trimmedUsername,
        password,
        note: note.trim() || null,
      });
      const entries = await browserClient.listPasswords(space.space_id);
      setPasswords(entries);
      setRevealed({});
      setPassword("");
      setNotice(t("Password saved"));
    } catch (failure) {
      setError(errorText(failure, t("Failed to save password")));
    } finally {
      setSaving(false);
    }
  };

  const handleToggleReveal = async (entry: BrowserPasswordSummary) => {
    if (Object.hasOwn(revealed, entry.entry_id)) {
      setRevealed((current) => {
        const next = { ...current };
        delete next[entry.entry_id];
        return next;
      });
      return;
    }
    if (busyId) {
      return;
    }
    setBusyId(entry.entry_id);
    setError(null);
    setNotice(null);
    try {
      const response = await browserClient.revealPassword(
        space.space_id,
        entry.entry_id,
      );
      setRevealed((current) => ({
        ...current,
        [entry.entry_id]: response.password,
      }));
    } catch (failure) {
      setError(errorText(failure, t("Failed to reveal password")));
    } finally {
      setBusyId((current) => (current === entry.entry_id ? null : current));
    }
  };

  const handleCopyPassword = async (entry: BrowserPasswordSummary) => {
    const plaintext = revealed[entry.entry_id];
    if (plaintext === undefined) {
      return;
    }
    setError(null);
    setNotice(null);
    try {
      const clipboard =
        typeof navigator !== "undefined" ? navigator.clipboard : undefined;
      if (!clipboard || typeof clipboard.writeText !== "function") {
        throw new Error(t("Could not copy password."));
      }
      await clipboard.writeText(plaintext);
      setNotice(t("Password copied"));
    } catch (failure) {
      setError(errorText(failure, t("Could not copy password.")));
    }
  };

  const handleDeletePassword = async (entry: BrowserPasswordSummary) => {
    if (busyId) {
      return;
    }
    setBusyId(entry.entry_id);
    setError(null);
    setNotice(null);
    try {
      await browserClient.deletePassword(space.space_id, entry.entry_id);
      setPasswords((current) =>
        current.filter((item) => item.entry_id !== entry.entry_id),
      );
      setRevealed((current) => {
        if (!Object.hasOwn(current, entry.entry_id)) {
          return current;
        }
        const next = { ...current };
        delete next[entry.entry_id];
        return next;
      });
      setNotice(t("Password deleted"));
    } catch (failure) {
      setError(errorText(failure, t("Failed to delete password")));
    } finally {
      setBusyId((current) => (current === entry.entry_id ? null : current));
    }
  };

  return (
    <section
      aria-label={t("Passwords")}
      data-testid="browser-passwords-panel"
      className="flex flex-col gap-3"
    >
      <SpaceHeader space={space} />

      <form
        onSubmit={(event) => void handleSavePassword(event)}
        className="flex flex-col gap-2 rounded-lg border border-border bg-surface p-2"
      >
        <h4 className="text-[11px] font-semibold text-foreground">
          {t("Add or update password")}
        </h4>
        <div className="grid grid-cols-2 gap-2">
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Origin")}</span>
            <input
              aria-label={t("Origin")}
              data-testid="browser-password-origin"
              value={origin}
              spellCheck={false}
              autoComplete="off"
              placeholder="https://example.com"
              onChange={(event) => setOrigin(event.target.value)}
              className="h-7 rounded-md border border-border bg-surface-raised px-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Username")}</span>
            <input
              aria-label={t("Username")}
              data-testid="browser-password-username"
              value={username}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => setUsername(event.target.value)}
              className="h-7 rounded-md border border-border bg-surface-raised px-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Password")}</span>
            <input
              type="password"
              aria-label={t("Password")}
              data-testid="browser-password-secret"
              value={password}
              autoComplete="new-password"
              onChange={(event) => setPassword(event.target.value)}
              className="h-7 rounded-md border border-border bg-surface-raised px-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
          <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
            <span>{t("Note")}</span>
            <input
              aria-label={t("Note")}
              data-testid="browser-password-note"
              value={note}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => setNote(event.target.value)}
              className="h-7 rounded-md border border-border bg-surface-raised px-2 text-[11px] text-foreground outline-none placeholder:text-muted-foreground focus:border-accent"
            />
          </label>
        </div>
        <div className="flex justify-end">
          <Button
            type="submit"
            size="sm"
            data-testid="browser-password-save"
            disabled={saving || !origin.trim() || !username.trim() || !password}
          >
            {saving ? t("Saving…") : t("Save password")}
          </Button>
        </div>
      </form>

      {error || notice ? (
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

      {loading ? (
        <p className="text-[11px] text-muted-foreground">
          {t("Loading passwords…")}
        </p>
      ) : passwords.length === 0 ? (
        <p className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground">
          {t("No saved passwords yet.")}
        </p>
      ) : (
        <ul
          aria-label={t("Saved passwords")}
          className="m-0 flex list-none flex-col gap-1.5 p-0"
        >
          {passwords.map((entry) => {
            const plaintext = revealed[entry.entry_id];
            const isRevealed = plaintext !== undefined;
            const busy = busyId === entry.entry_id;
            return (
              <li
                key={entry.entry_id}
                data-testid={`browser-password-${entry.entry_id}`}
                className="flex flex-col gap-1.5 rounded-lg border border-border bg-surface p-2"
              >
                <div className="flex items-center gap-2">
                  <span
                    className="min-w-0 flex-1 truncate text-[11px] font-medium text-foreground"
                    title={entry.origin}
                  >
                    {entry.origin}
                  </span>
                  <span className="min-w-0 truncate text-[10px] text-muted-foreground">
                    {entry.username}
                  </span>
                </div>
                {entry.note ? (
                  <p className="m-0 text-[10px] text-muted-foreground">
                    {entry.note}
                  </p>
                ) : null}
                {isRevealed ? (
                  <div className="flex items-center gap-1">
                    <code
                      data-testid={`browser-password-plaintext-${entry.entry_id}`}
                      className="min-w-0 flex-1 truncate rounded-sm bg-surface-muted px-1.5 py-0.5 font-mono text-[10px] text-foreground"
                    >
                      {plaintext}
                    </code>
                    <Button
                      type="button"
                      size="sm"
                      variant="secondary"
                      onClick={() => void handleCopyPassword(entry)}
                    >
                      {t("Copy")}
                    </Button>
                  </div>
                ) : null}
                <div className="flex items-center justify-end gap-1">
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled={busy}
                    onClick={() => void handleToggleReveal(entry)}
                  >
                    {isRevealed ? t("Hide") : t("Reveal")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled={busy}
                    onClick={() => void handleDeletePassword(entry)}
                  >
                    {t("Delete")}
                  </Button>
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

export function BrowserSpaceAdvancedTabs({
  tab,
  space,
  browserClient,
  onSpaceUpdated,
}: BrowserSpaceAdvancedTabsProps) {
  const t = useT();
  if (!browserClient) {
    return (
      <p
        role="alert"
        data-testid={`browser-${tab}-panel`}
        className="rounded-lg border border-dashed border-border px-3 py-6 text-center text-[11px] text-muted-foreground"
      >
        {t("Advanced browser controls are unavailable for this space.")}
      </p>
    );
  }
  if (tab === "identity") {
    return (
      <IdentityCookiesPanel
        space={space}
        browserClient={browserClient}
        onSpaceUpdated={onSpaceUpdated}
      />
    );
  }
  if (tab === "extensions") {
    return <ExtensionsPanel space={space} browserClient={browserClient} />;
  }
  return <PasswordsPanel space={space} browserClient={browserClient} />;
}
