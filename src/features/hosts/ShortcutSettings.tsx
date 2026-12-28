import {
  DEFAULT_COMPOSER_UNDO_SHORTCUT,
  DEFAULT_NEW_THREAD_SHORTCUT,
  parseShortcut,
} from "@braid/client-runtime";
import { RotateCcw } from "lucide-react";
import { type KeyboardEvent, useRef, useState } from "react";
import {
  chordFromEvent,
  formatShortcut,
  isMacPlatform,
  reservedShortcutReason,
  resolvedComposerUndoShortcut,
  resolvedNewThreadShortcut,
  storedShortcutFromChord,
} from "@/app/keyboard-shortcuts";
import { Button } from "@/components/ui/button";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

export type ShortcutSettingsProps = {
  /** Persisted New Thread chord, already canonicalized by the store. */
  newThreadShortcut: string;
  /** Persists a new chord; the value is canonical text from this recorder. */
  onChangeNewThreadShortcut: (shortcut: string) => void;
  /** Persisted composer undo chord; omitted keeps the undo row unmounted. */
  composerUndoShortcut?: string;
  /** Applies a recorded composer undo chord. */
  onChangeComposerUndoShortcut?: (shortcut: string) => void;
};

/**
 * Settings group for the workbench keyboard chords. Recording takes the next
 * chord the operator presses on the armed control: the handler stops the event
 * before it reaches the document listeners, so recording `Mod+K` never opens
 * the palette and word keys never reach the composer. `Escape` cancels, and a
 * key with no `Mod` or `Alt` is refused because the workbench would have to
 * swallow every bare letter to honour it. Blur ends the recording, so the
 * previous chord stays live instead of a stray keystroke replacing it.
 */
export function ShortcutSettings({
  newThreadShortcut,
  onChangeNewThreadShortcut,
  composerUndoShortcut,
  onChangeComposerUndoShortcut,
}: ShortcutSettingsProps) {
  const t = useT();
  const resolvedNewThread = resolvedNewThreadShortcut(newThreadShortcut);
  const resolvedComposerUndo =
    resolvedComposerUndoShortcut(composerUndoShortcut);

  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-xs font-semibold tracking-wide text-foreground uppercase">
        {t("Shortcuts")}
      </h3>
      <ShortcutRecorderRow
        title={t("New thread")}
        description={t(
          "Opens a conversation in the selected project, or in No Project when the host lists none.",
        )}
        recordAriaLabel={t("Record new thread shortcut")}
        resetAriaLabel={t("Reset new thread shortcut")}
        value={resolvedNewThread}
        defaultValue={DEFAULT_NEW_THREAD_SHORTCUT}
        onChange={onChangeNewThreadShortcut}
        conflictName={(stored) =>
          reservedShortcutReason(stored, t, {
            ...(composerUndoShortcut !== undefined
              ? {
                  taken: [
                    {
                      shortcut: resolvedComposerUndo,
                      name: "Undo input",
                    },
                  ],
                }
              : {}),
          })
        }
      />
      {composerUndoShortcut !== undefined &&
      onChangeComposerUndoShortcut !== undefined ? (
        <ShortcutRecorderRow
          title={t("Undo input")}
          description={t(
            "Reverts the last input batch in the message field instead of clearing it all.",
          )}
          recordAriaLabel={t("Record undo input shortcut")}
          resetAriaLabel={t("Reset undo input shortcut")}
          value={resolvedComposerUndo}
          defaultValue={DEFAULT_COMPOSER_UNDO_SHORTCUT}
          onChange={onChangeComposerUndoShortcut}
          conflictName={(stored) =>
            reservedShortcutReason(stored, t, {
              allowUndo: true,
              taken: [{ shortcut: resolvedNewThread, name: "New thread" }],
            })
          }
        />
      ) : null}
    </section>
  );
}

type ShortcutRecorderRowProps = {
  title: string;
  description: string;
  recordAriaLabel: string;
  resetAriaLabel: string;
  value: string;
  defaultValue: string;
  onChange: (shortcut: string) => void;
  conflictName: (stored: string) => string | null;
};

function ShortcutRecorderRow({
  title,
  description,
  recordAriaLabel,
  resetAriaLabel,
  value,
  defaultValue,
  onChange,
  conflictName,
}: ShortcutRecorderRowProps) {
  const t = useT();
  const [recording, setRecording] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const buttonRef = useRef<HTMLButtonElement | null>(null);
  const mac = isMacPlatform();
  const isDefault = value === defaultValue;

  const startRecording = () => {
    setNotice(null);
    setRecording(true);
    buttonRef.current?.focus();
  };

  const stopRecording = () => {
    setRecording(false);
    setNotice(null);
  };

  const onRecorderKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) {
      return;
    }
    // The recording owns this chord: no other workbench listener may see it.
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") {
      stopRecording();
      return;
    }
    const chord = chordFromEvent(event.nativeEvent);
    if (!chord) {
      setNotice(t("Hold Command or Control (or Option) with one key."));
      return;
    }
    const stored = storedShortcutFromChord(chord);
    const reserved = conflictName(stored);
    if (reserved) {
      setNotice(
        t("{name} already uses that key combination.", { name: reserved }),
      );
      return;
    }
    // A key the grammar cannot serialize back (a space, or `+` which is the
    // chord separator) would be dropped on reload, so it is refused here.
    if (parseShortcut(stored) === null) {
      setNotice(t("That key cannot be bound. Try a letter, digit or symbol."));
      return;
    }
    // A Shifted symbol reports its unshifted ASCII key, so a stored `Mod+?`
    // could never rebuild the event; Shift therefore binds letters and digits
    // only, where `Key*`/`Digit*` already describe the physical key.
    if (chord.shift && !/[a-z0-9]/i.test(chord.key)) {
      setNotice(t("Shift works with letters and digits only."));
      return;
    }
    onChange(stored);
    stopRecording();
  };

  const reset = () => {
    stopRecording();
    onChange(defaultValue);
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-3 rounded-md border border-border p-2">
        <div className="flex min-w-0 flex-col">
          <span className="text-sm font-medium text-foreground">{title}</span>
          <span className="text-xs text-muted-foreground">{description}</span>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          <Button
            ref={buttonRef}
            size="sm"
            variant="secondary"
            aria-label={recordAriaLabel}
            aria-pressed={recording}
            data-recording={recording ? "true" : undefined}
            className={cn(
              "min-w-24 justify-center font-mono",
              recording && "border-accent text-accent",
            )}
            onKeyDown={onRecorderKeyDown}
            onBlur={stopRecording}
            onClick={() => {
              if (recording) {
                stopRecording();
              } else {
                startRecording();
              }
            }}
          >
            {recording ? t("Press keys…") : formatShortcut(value, mac)}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            aria-label={resetAriaLabel}
            title={t("Reset to default")}
            disabled={isDefault}
            onClick={reset}
          >
            <RotateCcw aria-hidden="true" className="size-3.5" />
          </Button>
        </div>
      </div>
      <p className="text-[0.65rem] text-muted-foreground">
        {recording
          ? t("Press Command or Control plus a key. Escape cancels.")
          : t("Default {shortcut}.", {
              shortcut: formatShortcut(defaultValue, mac),
            })}
      </p>
      {notice ? (
        <p className="text-xs text-danger" role="alert">
          {notice}
        </p>
      ) : null}
    </div>
  );
}
