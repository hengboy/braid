// biome-ignore-all lint/a11y/useSemanticElements: the message field is a contenteditable div that mirrors the textarea.

import { Sparkles, SquareSlash, Users } from "lucide-react";
import {
  type ClipboardEvent,
  type CompositionEvent,
  type DragEvent,
  type FormEvent,
  type HTMLAttributes,
  type KeyboardEvent,
  type SyntheticEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { AgentLogo } from "@/components/agentic/agent-logo";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import {
  type ComposerPill,
  extensionToken,
  isExtensionKind,
  splitExtensionSegments,
} from "./agentExtensions";

export type ComposerInputCaret = { offset: number; nonce: number };

/**
 * Whether a key event belongs to an IME composition. WebKit reports the
 * composition-committing Enter with `isComposing: false` and `keyCode: 229`,
 * so the deprecated code still gates a send on the desktop webview.
 */
export function isComposingKey(event: {
  isComposing: boolean;
  keyCode: number;
}): boolean {
  return event.isComposing || event.keyCode === 229;
}

/** How one field change reached the draft, for undo batch grouping. */
export type ComposerInputChangeKind =
  | "typing"
  | "paste"
  | "insert"
  | "composition";

export type ComposerInputProps = {
  value: string;
  tokens: ComposerPill[];
  revision: number;
  caret: ComposerInputCaret | null;
  placeholder: string;
  disabled?: boolean;
  /** Focuses the field once on mount, with the caret after any restored text. */
  focusOnMount?: boolean;
  onChange: (
    value: string,
    caret: number,
    kind?: ComposerInputChangeKind,
  ) => void;
  onCaretChange: (caret: number) => void;
  onCompositionStart?: () => void;
  onCompositionEnd?: (value: string, caret: number) => void;
  onKeyDown?: (event: KeyboardEvent<HTMLDivElement>) => void;
  onDragOver?: (event: DragEvent<HTMLDivElement>) => void;
  onDrop?: (event: DragEvent<HTMLDivElement>) => void;
  /** Receives clipboard files instead of pasting their text. */
  onPasteFiles?: (files: File[]) => void;
};

const ROOT_CLASSES = [
  "w-full whitespace-pre-wrap break-words overflow-y-auto min-h-12 max-h-48 min-w-0",
  "border-0 bg-transparent px-1 py-2 text-sm text-foreground focus-visible:outline-none",
].join(" ");

const PLACEHOLDER_CLASSES = [
  "pointer-events-none absolute top-2 right-1 left-1 select-none",
  "whitespace-pre-wrap break-words text-sm text-muted-foreground",
].join(" ");

const PILL_CLASSES = [
  "mx-0.5 inline-flex max-w-full items-center gap-1 rounded-full border border-accent/30",
  "bg-accent/10 py-0.5 pr-2 pl-1.5 align-middle text-xs text-foreground",
].join(" ");

const TEXT_NODE = 3;

function isElement(node: Node): node is HTMLElement {
  return node.nodeType === 1;
}

/** Appends plain text to a node, turning every newline into a line break. */
function appendText(parent: Node, text: string): void {
  const doc = parent.ownerDocument;
  if (!doc) {
    return;
  }
  const parts = text.split("\n");
  parts.forEach((part, index) => {
    if (index > 0) {
      parent.appendChild(doc.createElement("br"));
    }
    if (part.length > 0) {
      parent.appendChild(doc.createTextNode(part));
    }
  });
}

/** Builds one atomic inline pill host for a selected extension or mention. */
function buildPill(entry: ComposerPill): HTMLElement {
  const host = document.createElement("span");
  host.setAttribute("contenteditable", "false");
  host.setAttribute("data-token", extensionToken(entry));
  host.setAttribute("data-extension-kind", entry.kind);
  host.setAttribute("title", extensionToken(entry));
  host.className = PILL_CLASSES;

  const icon = document.createElement("span");
  icon.setAttribute("data-pill-icon", "");
  icon.className = "inline-flex shrink-0 items-center";
  host.appendChild(icon);

  const name = document.createElement("span");
  name.className = "max-w-40 truncate font-medium";
  name.textContent =
    entry.label ??
    (isExtensionKind(entry.kind) ? extensionToken(entry) : entry.name);
  host.appendChild(name);

  return host;
}

/** Serializes the field's DOM back to plain text, pills as their token. */
function serializeComposerInput(root: HTMLElement): string {
  let text = "";

  function visit(node: Node): void {
    node.childNodes.forEach((child) => {
      if (child.nodeType === TEXT_NODE) {
        text += (child as Text).data;
        return;
      }
      if (!isElement(child)) {
        return;
      }
      if (child.hasAttribute("data-token")) {
        text += child.getAttribute("data-token") ?? "";
        return;
      }
      if (child.tagName === "BR") {
        if (child.hasAttribute("data-composer-placeholder")) {
          return;
        }
        text += "\n";
        return;
      }
      if (child.tagName === "DIV" || child.tagName === "P") {
        if (text.length > 0 && !text.endsWith("\n")) {
          text += "\n";
        }
      }
      visit(child);
    });
  }

  visit(root);

  if (
    root.childNodes.length === 1 &&
    isElement(root.firstChild as Node) &&
    (root.firstChild as HTMLElement).tagName === "BR"
  ) {
    return "";
  }

  return text;
}

/** Plain-text offset of a DOM point, walking the same order as serialization. */
function offsetOfPoint(
  root: HTMLElement,
  targetNode: Node,
  targetOffset: number,
): number {
  let text = "";
  let result = -1;

  function advance(node: Node): void {
    if (node.nodeType === TEXT_NODE) {
      text += (node as Text).data;
      return;
    }
    if (!isElement(node)) {
      return;
    }
    if (node.hasAttribute("data-token")) {
      text += node.getAttribute("data-token") ?? "";
      return;
    }
    if (node.tagName === "BR") {
      if (node.hasAttribute("data-composer-placeholder")) {
        return;
      }
      text += "\n";
      return;
    }
    if (node.tagName === "DIV" || node.tagName === "P") {
      if (text.length > 0 && !text.endsWith("\n")) {
        text += "\n";
      }
    }
    node.childNodes.forEach(visit);
  }

  function visit(node: Node): boolean {
    if (node === targetNode) {
      if (node.nodeType === TEXT_NODE) {
        text += (node as Text).data.slice(0, targetOffset);
      } else if (isElement(node) && node.hasAttribute("data-token")) {
        if (targetOffset > 0) {
          text += node.getAttribute("data-token") ?? "";
        }
      } else if (isElement(node) && node.tagName === "BR") {
        if (
          targetOffset > 0 &&
          !node.hasAttribute("data-composer-placeholder")
        ) {
          text += "\n";
        }
      } else if (isElement(node)) {
        let index = 0;
        for (const child of Array.from(node.childNodes)) {
          if (index === targetOffset) {
            result = text.length;
            return true;
          }
          visit(child);
          index += 1;
        }
      }
      result = text.length;
      return true;
    }
    advance(node);
    return false;
  }

  visit(root);
  return result >= 0 ? result : text.length;
}

type CaretPoint = { node: Node; offset: number };

/** Maps a plain-text offset back to a DOM point in the field. */
function pointAtOffset(root: HTMLElement, target: number): CaretPoint {
  let position = 0;
  let lastCharacter = "";
  let found: CaretPoint | null = null;

  function indexOf(node: Node): number {
    return node.parentNode
      ? Array.prototype.indexOf.call(node.parentNode.childNodes, node)
      : 0;
  }

  function before(node: Node): CaretPoint {
    return { node: node.parentNode ?? root, offset: indexOf(node) };
  }

  function after(node: Node): CaretPoint {
    return { node: node.parentNode ?? root, offset: indexOf(node) + 1 };
  }

  function enter(node: Node): boolean {
    if (node.nodeType === TEXT_NODE) {
      const data = (node as Text).data;
      if (target <= position + data.length) {
        found = { node, offset: Math.max(0, target - position) };
        return true;
      }
      position += data.length;
      if (data.length > 0) {
        lastCharacter = data.charAt(data.length - 1);
      }
      return false;
    }
    if (!isElement(node)) {
      return false;
    }
    if (node.hasAttribute("data-token")) {
      const length = (node.getAttribute("data-token") ?? "").length;
      if (target <= position) {
        found = before(node);
        return true;
      }
      if (target <= position + length) {
        // A caret right after the atom belongs at the start of the text that
        // follows it, not at a bare element boundary where WebKit paints it at
        // the field's corner and lets the next keystroke merge with the token.
        const next = node.nextSibling;
        found =
          next && next.nodeType === TEXT_NODE
            ? { node: next, offset: 0 }
            : after(node);
        return true;
      }
      position += length;
      lastCharacter = "n";
      return false;
    }
    if (node.tagName === "BR") {
      if (node.hasAttribute("data-composer-placeholder")) {
        if (target === position) {
          found = before(node);
          return true;
        }
        return false;
      }
      if (target === position) {
        found = before(node);
        return true;
      }
      if (target === position + 1) {
        found = after(node);
        return true;
      }
      position += 1;
      lastCharacter = "\n";
      return false;
    }
    if (node.tagName === "DIV" || node.tagName === "P") {
      if (position > 0 && lastCharacter !== "\n") {
        if (target === position) {
          found = before(node);
          return true;
        }
        position += 1;
        lastCharacter = "\n";
      }
    }
    for (const child of Array.from(node.childNodes)) {
      if (enter(child)) {
        return true;
      }
    }
    if (target === position) {
      found = { node, offset: node.childNodes.length };
      return true;
    }
    return false;
  }

  enter(root);
  return found ?? { node: root, offset: root.childNodes.length };
}

function placeCaret(root: HTMLElement, offset: number): void {
  const point = pointAtOffset(root, offset);
  const document = root.ownerDocument;
  root.focus();
  const selection = document.getSelection();
  if (!selection) {
    return;
  }
  const range = document.createRange();
  range.setStart(point.node, point.offset);
  range.collapse(true);
  selection.removeAllRanges();
  selection.addRange(range);
}

/** Current caret position as a plain-text offset. */
function caretOffset(root: HTMLElement): number {
  const selection = root.ownerDocument.getSelection();
  if (!selection || selection.rangeCount === 0 || !selection.focusNode) {
    return serializeComposerInput(root).length;
  }
  const node = selection.focusNode;
  if (node !== root && !root.contains(node)) {
    return serializeComposerInput(root).length;
  }
  return offsetOfPoint(root, node, selection.focusOffset);
}

function autosize(root: HTMLElement): void {
  root.style.height = "auto";
  if (root.scrollHeight === 0) {
    return;
  }
  root.style.height = `${Math.min(root.scrollHeight, 192)}px`;
}

type PillSpan = { node: HTMLElement; start: number; end: number };

/** Plain-text start/end offsets of every pill, in document order. */
function collectPills(root: HTMLElement): PillSpan[] {
  const pills: PillSpan[] = [];
  let position = 0;
  let lastCharacter = "";

  function enter(node: Node): void {
    if (node.nodeType === TEXT_NODE) {
      const data = (node as Text).data;
      position += data.length;
      if (data.length > 0) {
        lastCharacter = data.charAt(data.length - 1);
      }
      return;
    }
    if (!isElement(node)) {
      return;
    }
    if (node.hasAttribute("data-token")) {
      const token = node.getAttribute("data-token") ?? "";
      pills.push({ node, start: position, end: position + token.length });
      position += token.length;
      lastCharacter = "n";
      return;
    }
    if (node.tagName === "BR") {
      position += 1;
      lastCharacter = "\n";
      return;
    }
    if (node.tagName === "DIV" || node.tagName === "P") {
      if (position > 0 && lastCharacter !== "\n") {
        position += 1;
        lastCharacter = "\n";
      }
    }
    node.childNodes.forEach(enter);
  }

  enter(root);
  return pills;
}

/** Inserts plain clipboard text at the caret, newlines as line breaks. */
function insertPlainText(root: HTMLElement, text: string): void {
  const document = root.ownerDocument;
  const selection = document.getSelection();
  let range: Range;
  if (selection && selection.rangeCount > 0) {
    range = selection.getRangeAt(0);
    if (!root.contains(range.commonAncestorContainer)) {
      range = document.createRange();
      range.selectNodeContents(root);
      range.collapse(false);
    }
  } else {
    range = document.createRange();
    range.selectNodeContents(root);
    range.collapse(false);
  }

  if (!range.collapsed) {
    range.deleteContents();
  }

  const fragment = document.createDocumentFragment();
  const parts = text.split("\n");
  parts.forEach((part, index) => {
    if (index > 0) {
      fragment.appendChild(document.createElement("br"));
    }
    if (part.length > 0) {
      fragment.appendChild(document.createTextNode(part));
    }
  });
  const last = fragment.lastChild;
  range.insertNode(fragment);

  // A pasted newline that ends the draft needs the same caret-only break the
  // rebuilt field adds: without it a contenteditable folds the caret back onto
  // the line above, so the next keystroke edits that line while the caret looks
  // like it is on the empty one.
  for (const placeholder of Array.from(
    root.querySelectorAll("[data-composer-placeholder]"),
  )) {
    placeholder.remove();
  }
  if (serializeComposerInput(root).endsWith("\n")) {
    const placeholder = document.createElement("br");
    placeholder.setAttribute("data-composer-placeholder", "");
    root.appendChild(placeholder);
  }

  if (last && selection) {
    const after = document.createRange();
    after.setStartAfter(last);
    after.collapse(true);
    selection.removeAllRanges();
    selection.addRange(after);
  }
}

type PillHost = { node: HTMLElement; entry: ComposerPill };

export function ComposerInput({
  value,
  tokens,
  revision,
  caret,
  placeholder,
  disabled = false,
  focusOnMount = false,
  onChange,
  onCaretChange,
  onCompositionStart,
  onCompositionEnd,
  onKeyDown,
  onDragOver,
  onDrop,
  onPasteFiles,
}: ComposerInputProps) {
  const t = useT();
  const rootRef = useRef<HTMLDivElement>(null);
  const builtRevision = useRef<number | null>(null);
  const appliedNonce = useRef<number | null>(null);
  const composingRef = useRef(false);
  const justEndedCompositionRef = useRef(false);
  const compositionResetRef = useRef<ReturnType<typeof setTimeout> | null>(
    null,
  );
  const [pillHosts, setPillHosts] = useState<PillHost[]>([]);

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root || builtRevision.current === revision) {
      return;
    }

    const hosts: PillHost[] = [];
    root.replaceChildren();
    for (const segment of splitExtensionSegments(value, tokens)) {
      if (segment.kind === "text") {
        appendText(root, segment.text);
      } else {
        const host = buildPill(segment.entry);
        root.appendChild(host);
        hosts.push({ node: host, entry: segment.entry });
      }
    }

    // A trailing newline needs one break more than its own, because a
    // contenteditable folds a caret that sits after the last break back onto
    // the line above: the next keystroke would edit that line while the caret
    // looks like it is on the empty one. This break carries no content — the
    // serializer and every offset walk skip it.
    if (value.endsWith("\n")) {
      const placeholder = root.ownerDocument.createElement("br");
      placeholder.setAttribute("data-composer-placeholder", "");
      root.appendChild(placeholder);
    }

    builtRevision.current = revision;
    setPillHosts(hosts);
    autosize(root);

    if (caret && appliedNonce.current !== caret.nonce) {
      placeCaret(root, caret.offset);
      appliedNonce.current = caret.nonce;
    }
  });

  useEffect(() => {
    const root = rootRef.current;
    if (!focusOnMount || disabled || !root) {
      return;
    }
    // Mount only: a later re-render must never move the caret.
    const end = serializeComposerInput(root).length;
    placeCaret(root, end);
    onCaretChange(end);
  }, []);

  useEffect(
    () => () => {
      if (compositionResetRef.current !== null) {
        clearTimeout(compositionResetRef.current);
      }
    },
    [],
  );

  function handleInput(event: FormEvent<HTMLDivElement>): void {
    const root = event.currentTarget;
    const kind: ComposerInputChangeKind =
      composingRef.current || justEndedCompositionRef.current
        ? "composition"
        : "typing";
    justEndedCompositionRef.current = false;
    autosize(root);
    const offset = caretOffset(root);
    onChange(serializeComposerInput(root), offset, kind);
    onCaretChange(offset);
  }

  function handleCompositionStart(): void {
    composingRef.current = true;
    justEndedCompositionRef.current = false;
    if (compositionResetRef.current !== null) {
      clearTimeout(compositionResetRef.current);
      compositionResetRef.current = null;
    }
    onCompositionStart?.();
  }

  function handleCompositionEnd(event: CompositionEvent<HTMLDivElement>): void {
    composingRef.current = false;
    justEndedCompositionRef.current = true;
    if (compositionResetRef.current !== null) {
      clearTimeout(compositionResetRef.current);
    }
    // The input event paired with compositionend arrives in the same turn;
    // after that the flag drops so the next real keystroke is plain typing.
    compositionResetRef.current = setTimeout(() => {
      justEndedCompositionRef.current = false;
      compositionResetRef.current = null;
    }, 0);
    const root = event.currentTarget;
    const offset = caretOffset(root);
    onCaretChange(offset);
    onCompositionEnd?.(serializeComposerInput(root), offset);
  }

  function handleCaret(event: SyntheticEvent<HTMLDivElement>): void {
    onCaretChange(caretOffset(event.currentTarget));
  }

  function removePill(event: KeyboardEvent<HTMLDivElement>): boolean {
    if (disabled) {
      return false;
    }
    if (event.key !== "Backspace" && event.key !== "Delete") {
      return false;
    }
    const root = event.currentTarget;
    const selection = root.ownerDocument.getSelection();
    if (
      !selection ||
      selection.rangeCount === 0 ||
      !selection.isCollapsed ||
      !selection.focusNode
    ) {
      return false;
    }
    const focus = selection.focusNode;
    if (focus !== root && !root.contains(focus)) {
      return false;
    }
    const offset = offsetOfPoint(root, focus, selection.focusOffset);
    const backward = event.key === "Backspace";
    const target = collectPills(root).find((pill) =>
      backward ? pill.end === offset : pill.start === offset,
    );
    if (!target) {
      return false;
    }
    event.preventDefault();
    target.node.remove();
    autosize(root);
    placeCaret(root, target.start);
    onChange(serializeComposerInput(root), target.start, "typing");
    return true;
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
    if (isComposingKey(event.nativeEvent)) {
      return;
    }
    if (removePill(event)) {
      return;
    }
    onKeyDown?.(event);
  }

  /** Inserts accepted plain text and reports the new draft and caret. */
  function acceptPlainText(text: string, kind: "paste" | "insert"): void {
    const root = rootRef.current;
    if (!root || text.length === 0) {
      return;
    }
    insertPlainText(root, text);
    autosize(root);
    const offset = caretOffset(root);
    onChange(serializeComposerInput(root), offset, kind);
    onCaretChange(offset);
  }

  /** Clipboard files, so a screenshot or Finder copy becomes an attachment. */
  function clipboardFiles(data: DataTransfer): File[] {
    const items = data.items;
    const files: File[] = [];
    for (let index = 0; index < (items?.length ?? 0); index += 1) {
      const item = items?.[index];
      if (item?.kind !== "file") {
        continue;
      }
      const file = item.getAsFile();
      if (file) {
        files.push(file);
      }
    }
    if (files.length === 0) {
      for (const file of Array.from(data.files ?? [])) {
        files.push(file);
      }
    }
    return files;
  }

  function handlePaste(event: ClipboardEvent<HTMLDivElement>): void {
    if (disabled) {
      return;
    }
    const files = clipboardFiles(event.clipboardData);
    if (files.length > 0 && onPasteFiles) {
      event.preventDefault();
      onPasteFiles(files);
      return;
    }
    event.preventDefault();
    acceptPlainText(event.clipboardData.getData("text/plain"), "paste");
  }

  function handleDrop(event: DragEvent<HTMLDivElement>): void {
    onDrop?.(event);
    // A thread drop is handled by the composer; any other drop stays plain text
    // so a dragged image never renders a DOM the serialized draft ignores.
    if (event.defaultPrevented) {
      return;
    }
    event.preventDefault();
    if (disabled) {
      return;
    }
    acceptPlainText(event.dataTransfer.getData("text/plain"), "insert");
  }

  const rootAttributes: HTMLAttributes<HTMLDivElement> & {
    placeholder: string;
  } = { placeholder };

  return (
    <div className="relative min-w-0 flex-1">
      <div
        {...rootAttributes}
        ref={rootRef}
        contentEditable={!disabled}
        suppressContentEditableWarning
        tabIndex={disabled ? -1 : 0}
        role="textbox"
        aria-multiline="true"
        aria-label={t("Message")}
        data-empty={value.length === 0 ? "true" : "false"}
        className={cn(
          ROOT_CLASSES,
          disabled ? "cursor-not-allowed opacity-50" : null,
        )}
        onInput={handleInput}
        onKeyDown={handleKeyDown}
        onKeyUp={handleCaret}
        onCompositionStart={handleCompositionStart}
        onCompositionEnd={handleCompositionEnd}
        onMouseUp={handleCaret}
        onPaste={handlePaste}
        onDragOver={onDragOver}
        onDrop={handleDrop}
      >
        {pillHosts.map(({ node, entry }, index) => {
          const target = node.querySelector("[data-pill-icon]");
          if (!target) {
            return null;
          }
          return createPortal(
            entry.kind === "command" ? (
              <SquareSlash
                aria-hidden="true"
                className="size-3 shrink-0 text-accent"
              />
            ) : entry.kind === "team_agent" || entry.kind === "worker" ? (
              entry.provider ? (
                <AgentLogo
                  providerId={entry.provider}
                  className="size-3 shrink-0 text-accent"
                />
              ) : (
                <Users
                  aria-hidden="true"
                  className="size-3 shrink-0 text-accent"
                />
              )
            ) : (
              <Sparkles
                aria-hidden="true"
                className="size-3 shrink-0 text-accent"
              />
            ),
            target,
            `${extensionToken(entry)}:${index}`,
          );
        })}
      </div>
      {value.length === 0 ? (
        <span aria-hidden="true" className={PLACEHOLDER_CLASSES}>
          {placeholder}
        </span>
      ) : null}
    </div>
  );
}
