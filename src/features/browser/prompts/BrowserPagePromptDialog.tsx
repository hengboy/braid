import type {
  BrowserPagePrompt,
  BrowserPromptRespondRequest,
} from "@braid/protocol-ts";
import { AlertTriangle } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import { Button } from "@/components/ui/button";
import { useEscapeDismiss } from "@/components/ui/escape-layer";
import { useT } from "@/lib/i18n";

export type BrowserPagePromptDialogProps = {
  prompts: BrowserPagePrompt[];
  onRespond: (
    sessionId: string,
    promptId: string,
    request: BrowserPromptRespondRequest,
  ) => Promise<void> | void;
};

/**
 * Unified modal surface for page-level JavaScript dialogs, HTTP authentication
 * challenges and site permission prompts. Escape is equivalent to Cancel.
 */
export function BrowserPagePromptDialog({
  prompts,
  onRespond,
}: BrowserPagePromptDialogProps) {
  const t = useT();
  const prompt = prompts[0] ?? null;
  const [promptText, setPromptText] = useState("");
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [rememberSite, setRememberSite] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setPromptText(prompt?.default_value ?? "");
    setUsername("");
    setPassword("");
    setRememberSite(false);
    setSubmitting(false);
    setError(null);
  }, [prompt?.default_value, prompt?.prompt_id]);

  const respond = async (accept: boolean) => {
    if (!prompt || submitting) {
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const request: BrowserPromptRespondRequest = { accept };
      if (prompt.kind === "prompt") {
        request.prompt_text = promptText;
      } else if (prompt.kind === "http_auth") {
        request.username = username;
        request.password = password;
      } else if (prompt.kind === "permission") {
        request.remember_site = rememberSite;
      }
      await onRespond(prompt.session_id, prompt.prompt_id, request);
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : t("Prompt could not be delivered."),
      );
    } finally {
      setSubmitting(false);
    }
  };

  useEscapeDismiss(prompt !== null, () => {
    if (!submitting) {
      void respond(false);
    }
  });

  if (!prompt) {
    return null;
  }

  const title =
    prompt.kind === "alert"
      ? t("Page alert")
      : prompt.kind === "confirm"
        ? t("Page confirmation")
        : prompt.kind === "prompt"
          ? t("Page prompt")
          : prompt.kind === "http_auth"
            ? t("Sign in required")
            : prompt.kind === "permission"
              ? t("Site permission request")
              : t("Page prompt");
  const confirmLabel =
    prompt.kind === "alert"
      ? t("OK")
      : prompt.kind === "http_auth"
        ? t("Sign in")
        : prompt.kind === "permission"
          ? t("Allow")
          : t("Confirm");
  const isAlert = prompt.kind === "alert";

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void respond(true);
  };

  return (
    <div className="absolute inset-0 z-50 flex items-center justify-center bg-scrim/50 p-4">
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid="browser-page-prompt"
        data-prompt-kind={prompt.kind}
        className="flex w-full max-w-md flex-col rounded-card border border-border-strong bg-surface-raised text-xs shadow-2xl"
      >
        <form onSubmit={handleSubmit} className="flex flex-col">
          <header className="border-b border-border px-3 py-2">
            <h2 className="text-sm font-semibold text-foreground">{title}</h2>
          </header>
          <div className="flex flex-col gap-2.5 px-3 py-3">
            {prompt.origin ? (
              <p className="truncate font-mono text-[10px] text-muted-foreground">
                {prompt.origin}
              </p>
            ) : null}
            {prompt.permission ? (
              <p className="text-[11px] text-muted-foreground">
                <span className="font-medium text-foreground">
                  {t("Permission")}:
                </span>{" "}
                {prompt.permission}
              </p>
            ) : null}
            <p className="break-words text-xs text-foreground">
              {prompt.message || title}
            </p>

            {prompt.kind === "prompt" ? (
              <input
                data-testid="browser-prompt-input"
                aria-label={t("Prompt response")}
                value={promptText}
                spellCheck={false}
                autoComplete="off"
                onChange={(event) => setPromptText(event.target.value)}
                className="h-8 w-full rounded-md border border-border bg-surface px-2 text-xs text-foreground outline-none focus:border-accent"
              />
            ) : null}

            {prompt.kind === "http_auth" ? (
              <div className="flex flex-col gap-2">
                <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
                  <span>{t("Username")}</span>
                  <input
                    data-testid="browser-prompt-username"
                    aria-label={t("Username")}
                    value={username}
                    autoComplete="username"
                    onChange={(event) => setUsername(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-surface px-2 text-xs text-foreground outline-none focus:border-accent"
                  />
                </label>
                <label className="flex flex-col gap-1 text-[10px] text-muted-foreground">
                  <span>{t("Password")}</span>
                  <input
                    data-testid="browser-prompt-password"
                    aria-label={t("Password")}
                    type="password"
                    value={password}
                    autoComplete="current-password"
                    onChange={(event) => setPassword(event.target.value)}
                    className="h-8 w-full rounded-md border border-border bg-surface px-2 text-xs text-foreground outline-none focus:border-accent"
                  />
                </label>
              </div>
            ) : null}

            {prompt.kind === "permission" ? (
              <label className="flex items-center gap-2 text-[11px] text-foreground">
                <input
                  data-testid="browser-prompt-remember-site"
                  type="checkbox"
                  checked={rememberSite}
                  onChange={(event) => setRememberSite(event.target.checked)}
                  className="size-3.5 accent-accent"
                />
                <span>{t("Remember for this site")}</span>
              </label>
            ) : null}

            {error ? (
              <p
                role="alert"
                className="flex items-center gap-1.5 rounded-md border border-danger/40 bg-danger-surface px-2 py-1.5 text-[11px] text-danger"
              >
                <AlertTriangle aria-hidden="true" className="size-3 shrink-0" />
                {error}
              </p>
            ) : null}
          </div>
          <footer className="flex justify-end gap-2 border-t border-border px-3 py-2">
            {!isAlert ? (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                disabled={submitting}
                onClick={() => void respond(false)}
              >
                {t("Cancel")}
              </Button>
            ) : null}
            <Button type="submit" size="sm" disabled={submitting}>
              {submitting ? t("Responding…") : confirmLabel}
            </Button>
          </footer>
        </form>
      </div>
    </div>
  );
}
