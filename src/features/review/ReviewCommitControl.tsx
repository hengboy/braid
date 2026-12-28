import type { CommitMessageResponse, Workspace } from "@braid/protocol-ts";
import { ChevronDown, GitBranch, Upload, X } from "lucide-react";
import { useId, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { Menu, MenuItem } from "@/components/ui/menu";
import { Spinner } from "@/components/ui/spinner";
import { describeError, failureOf } from "@/lib/errors";
import { useT } from "@/lib/i18n";

export type ReviewCommitControlProps = {
  projectId: string;
  threadId: string;
  workspace: Workspace;
  onCommand?: (command: Record<string, unknown>) => unknown;
  onGenerateCommitMessage?: (
    workspaceId: string,
    threadId: string,
  ) => Promise<CommitMessageResponse | null>;
  onError?: (message: string) => void;
  totalFiles: number;
  totalAdditions: number;
  totalDeletions: number;
};

/**
 * Review header commit control: a split Commit/Push button plus the commit
 * dialog that generates and edits the commit message from the current diff.
 */
export function ReviewCommitControl({
  projectId,
  threadId,
  workspace,
  onCommand,
  onGenerateCommitMessage,
  onError,
  totalFiles,
  totalAdditions,
  totalDeletions,
}: ReviewCommitControlProps) {
  const t = useT();
  const inputId = useId();
  const [dialogOpen, setDialogOpen] = useState(false);
  const [draft, setDraft] = useState("");
  const draftRef = useRef("");
  const [emptyNotice, setEmptyNotice] = useState(false);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const [pending, setPending] = useState<"commit" | "push" | null>(null);
  const [generating, setGenerating] = useState(false);
  const openRef = useRef(false);
  const dialogSessionRef = useRef(0);
  const editedRef = useRef(false);
  const generationRef = useRef<Promise<CommitMessageResponse | null> | null>(
    null,
  );

  const applyDraft = (value: string) => {
    draftRef.current = value;
    setDraft(value);
  };

  const workspaceActive =
    workspace.status === "active" &&
    (workspace.kind === "worktree" || workspace.kind === "main");
  const canAct = Boolean(onCommand) && workspaceActive;
  const disabled = !canAct || pending !== null;

  const requestGeneration = (): Promise<CommitMessageResponse | null> => {
    if (generationRef.current) {
      return generationRef.current;
    }
    if (!onGenerateCommitMessage) {
      return Promise.resolve(null);
    }
    const entry = {
      promise: Promise.resolve<CommitMessageResponse | null>(null),
    };
    entry.promise = Promise.resolve()
      .then(() => onGenerateCommitMessage(workspace.workspace_id, threadId))
      .finally(() => {
        if (generationRef.current === entry.promise) {
          generationRef.current = null;
        }
      });
    generationRef.current = entry.promise;
    return entry.promise;
  };

  const runGeneration = async (
    overwrite: boolean,
  ): Promise<CommitMessageResponse | null> => {
    if (!onGenerateCommitMessage) {
      return null;
    }
    setDialogError(null);
    setGenerating(true);
    if (overwrite) {
      editedRef.current = false;
      setEmptyNotice(false);
    }
    try {
      const generated = await requestGeneration();
      if (!overwrite && editedRef.current) {
        return generated;
      }
      if (!generated) {
        setEmptyNotice(true);
        applyDraft("");
        return null;
      }
      const message = generated.message.trim();
      if (!message) {
        setDialogError(t("Could not generate a commit message."));
        return null;
      }
      applyDraft(message);
      setEmptyNotice(false);
      return generated;
    } catch (error) {
      if (overwrite || !editedRef.current) {
        setDialogError(
          describeError(error, t("Could not generate a commit message.")),
        );
      }
      return null;
    } finally {
      setGenerating(false);
    }
  };

  const openDialog = () => {
    if (!canAct || pending !== null || dialogOpen) {
      return;
    }
    setDialogError(null);
    setEmptyNotice(false);
    editedRef.current = false;
    openRef.current = true;
    dialogSessionRef.current += 1;
    setDialogOpen(true);
    if (draftRef.current.trim().length === 0 && onGenerateCommitMessage) {
      void runGeneration(false);
    }
  };

  const closeDialog = () => {
    if (pending === "commit") {
      return;
    }
    openRef.current = false;
    dialogSessionRef.current += 1;
    setDialogOpen(false);
  };

  const pushChanges = async () => {
    if (!onCommand || !canAct || pending !== null) {
      return;
    }
    setPending("push");
    try {
      const result = await onCommand({
        method: "workspace_push",
        project_id: projectId,
        workspace_id: workspace.workspace_id,
      });
      const failure = failureOf(result, t);
      if (failure) {
        onError?.(failure);
      }
    } catch (error) {
      onError?.(describeError(error));
    } finally {
      setPending(null);
    }
  };

  const submitCommit = async () => {
    if (!onCommand || !canAct || pending !== null || generating) {
      return;
    }
    const session = dialogSessionRef.current;
    let message = draftRef.current.trim();
    setDialogError(null);
    if (!message) {
      if (!onGenerateCommitMessage) {
        setDialogError(t("Enter a commit message."));
        return;
      }
      // An explicit submit asks for a fresh message, so the auto-open edit
      // guard must not suppress an empty-diff notice or a generation error.
      editedRef.current = false;
      const generated = await runGeneration(false);
      if (dialogSessionRef.current !== session || !openRef.current) {
        return;
      }
      const typed = draftRef.current.trim();
      if (typed) {
        message = typed;
      } else {
        if (!generated) {
          return;
        }
        const generatedMessage = generated.message.trim();
        if (!generatedMessage) {
          setDialogError(t("Could not generate a commit message."));
          return;
        }
        message = generatedMessage;
        applyDraft(message);
      }
    }
    setPending("commit");
    try {
      const result = await onCommand({
        method: "workspace_commit",
        project_id: projectId,
        workspace_id: workspace.workspace_id,
        message,
      });
      const failure = failureOf(result, t);
      if (failure) {
        setDialogError(failure);
        return;
      }
      setDialogOpen(false);
      openRef.current = false;
      applyDraft("");
      setDialogError(null);
      setEmptyNotice(false);
      editedRef.current = false;
    } catch (error) {
      setDialogError(describeError(error));
    } finally {
      setPending(null);
    }
  };

  const fileCountLabel =
    totalFiles === 1 ? t("1 file") : t("{count} files", { count: totalFiles });
  const branchName = workspace.branch_name.trim();
  const busy = generating || pending !== null;
  const hint =
    pending === "commit"
      ? t("Committing…")
      : generating
        ? t("Generating commit message from the current diff…")
        : draft.trim().length > 0
          ? t("Generated from the current diff. You can edit it.")
          : !onGenerateCommitMessage
            ? t("Write a commit message for the current changes.")
            : null;
  const hintBusy = pending === "commit" || generating;
  const branchDetails = (
    <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      {branchName ? (
        <span className="inline-flex max-w-full items-center gap-1 rounded-full border border-border bg-surface-muted px-2 py-0.5 font-mono text-[11px] text-foreground">
          <GitBranch aria-hidden="true" className="size-3 shrink-0" />
          <span className="truncate">{branchName}</span>
        </span>
      ) : null}
      <span>{fileCountLabel}</span>
      <span className="flex items-center gap-1 font-mono tabular-nums">
        <span className="text-success">+{totalAdditions}</span>
        <span className="text-danger">−{totalDeletions}</span>
      </span>
    </div>
  );

  return (
    <>
      <div className="inline-flex items-center">
        <Button
          size="sm"
          className="rounded-r-none"
          aria-haspopup="dialog"
          aria-busy={pending === "push" || pending === "commit"}
          disabled={disabled}
          onClick={openDialog}
        >
          {pending === "push" ? (
            <>
              <Spinner size="sm" className="shrink-0" />
              {t("Pushing…")}
            </>
          ) : (
            t("Commit")
          )}
        </Button>
        {disabled ? (
          <Button
            size="sm"
            disabled
            aria-label={t("More commit actions")}
            title={t("More commit actions")}
            className="rounded-l-none border-l-0 px-1.5"
          >
            <ChevronDown aria-hidden="true" className="size-3.5" />
          </Button>
        ) : (
          <Menu
            triggerLabel={t("More commit actions")}
            align="end"
            className="h-7 w-7 rounded-r-md rounded-l-none border border-l-0 border-accent bg-accent text-accent-foreground hover:bg-accent/90 hover:text-accent-foreground"
            trigger={<ChevronDown aria-hidden="true" className="size-3.5" />}
          >
            <MenuItem
              icon={<Upload aria-hidden="true" className="size-3.5" />}
              onClick={() => void pushChanges()}
            >
              {t("Push")}
            </MenuItem>
          </Menu>
        )}
      </div>

      <Dialog
        open={dialogOpen}
        onOpenChange={(nextOpen) => {
          if (nextOpen) {
            setDialogOpen(true);
          } else {
            closeDialog();
          }
        }}
        title={t("Commit changes")}
        className="relative w-[min(420px,calc(100vw-2rem))]"
        bodyClassName="mt-3 flex flex-col gap-2"
      >
        <button
          type="button"
          aria-label={t("Close")}
          title={t("Close")}
          disabled={pending === "commit"}
          onClick={closeDialog}
          className="absolute top-3 right-3 inline-flex size-6 items-center justify-center rounded-sm text-muted-foreground transition-colors hover:bg-surface-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
        >
          <X aria-hidden="true" className="size-3.5" />
        </button>
        {branchDetails}
        <div className="flex items-center justify-between gap-2">
          <label htmlFor={inputId} className="text-xs text-muted-foreground">
            {t("Commit message")}
          </label>
          {onGenerateCommitMessage ? (
            <Button
              size="sm"
              variant="ghost"
              disabled={busy || emptyNotice || !canAct}
              aria-busy={generating}
              onClick={() => void runGeneration(true)}
            >
              {generating ? (
                <>
                  <Spinner size="sm" className="shrink-0" />
                  {t("Generating…")}
                </>
              ) : (
                t("Regenerate")
              )}
            </Button>
          ) : null}
        </div>
        <textarea
          id={inputId}
          rows={4}
          aria-label={t("Commit message")}
          aria-busy={generating || pending === "commit"}
          placeholder={
            generating ? t("Generating commit message…") : t("Commit message")
          }
          value={draft}
          disabled={busy || emptyNotice || !canAct}
          onChange={(event) => {
            editedRef.current = true;
            setDialogError(null);
            applyDraft(event.target.value);
          }}
          className="w-full resize-y rounded-md border border-border bg-surface px-2 py-1.5 text-xs text-foreground placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-45"
        />
        {emptyNotice ? (
          <p className="text-xs text-muted-foreground">
            {t("No uncommitted changes to summarize.")}
          </p>
        ) : null}
        {hint ? (
          <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
            {hintBusy ? <Spinner size="sm" className="shrink-0" /> : null}
            {hint}
          </p>
        ) : null}
        {dialogError ? (
          <p role="alert" className="text-xs text-danger">
            {dialogError}
          </p>
        ) : null}
        <div className="mt-1 flex justify-end gap-2">
          <Button
            variant="outline"
            disabled={pending === "commit"}
            onClick={closeDialog}
          >
            {t("Cancel")}
          </Button>
          <Button
            disabled={busy || emptyNotice || !canAct}
            aria-busy={pending === "commit"}
            onClick={() => void submitCommit()}
          >
            {pending === "commit" ? (
              <>
                <Spinner size="sm" className="shrink-0" />
                {t("Committing…")}
              </>
            ) : (
              t("Commit")
            )}
          </Button>
        </div>
      </Dialog>
    </>
  );
}
