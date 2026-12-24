import type { AttachmentInfo, BrowserGrabPayload } from "@braid/protocol-ts";
import { requestComposerInsert } from "@/lib/composer-insert";

export type AttachGrabPayloadToComposerOptions = {
  threadId: string;
  payload: BrowserGrabPayload;
  screenshotBlob?: Blob | null;
  screenshotFileName?: string;
  onUploadAttachment?: (
    threadId: string,
    file: File,
  ) => Promise<AttachmentInfo>;
};

function roundDimension(value: number): string {
  return Number.isFinite(value) ? String(Math.round(value)) : "0";
}

function safeFileName(payload: BrowserGrabPayload): string {
  const raw = `${payload.tag_name || "element"}-screenshot.png`;
  return raw.replace(/[^a-zA-Z0-9._-]+/g, "-");
}

/** Renders one grabbed element as a structured Markdown context block. */
export function formatGrabPayloadAsMarkdown(
  payload: BrowserGrabPayload,
): string {
  const components =
    payload.react_components && payload.react_components.length > 0
      ? payload.react_components.join(" > ")
      : "-";
  const lines: string[] = [
    "## Element context",
    "",
    `- URL: ${payload.url}`,
    `- Title: ${payload.title}`,
    `- Tag: \`<${payload.tag_name}>\``,
    `- Role: ${payload.role?.trim() || "-"}`,
    `- Accessible name: ${payload.accessible_name?.trim() || "-"}`,
    `- Selector: \`${payload.selector}\``,
    `- Source file: ${payload.source_file?.trim() || "-"}`,
    `- React components: ${components}`,
    `- Element path: ${payload.element_path || "-"}`,
    `- Bounds: x=${roundDimension(payload.rect.x)}, y=${roundDimension(payload.rect.y)}, width=${roundDimension(payload.rect.width)}, height=${roundDimension(payload.rect.height)}`,
  ];
  if (payload.text_snippet?.trim()) {
    lines.push(`- Text snippet: ${payload.text_snippet.trim()}`);
  }
  if (payload.nearby_text?.trim()) {
    lines.push(`- Nearby text: ${payload.nearby_text.trim()}`);
  }
  if (payload.css_classes.length > 0) {
    lines.push(`- CSS classes: ${payload.css_classes.join(" ")}`);
  }
  const styleEntries = Object.entries(payload.computed_styles ?? {});
  if (styleEntries.length > 0) {
    lines.push("", "### Computed styles", "```css");
    for (const [key, value] of styleEntries) {
      lines.push(`${key}: ${value};`);
    }
    lines.push("```");
  }
  if (payload.html_snippet?.trim()) {
    lines.push("", "### HTML snippet", "```html", payload.html_snippet, "```");
  }
  return lines.join("\n");
}

/**
 * Inserts a grabbed element into the thread composer. When a screenshot blob
 * and an uploader are available the screenshot becomes a thread attachment and
 * the Markdown context is inserted alongside it; otherwise only text is sent.
 */
export async function attachGrabPayloadToComposer(
  options: AttachGrabPayloadToComposerOptions,
): Promise<void> {
  const markdown = formatGrabPayloadAsMarkdown(options.payload);
  if (options.screenshotBlob && options.onUploadAttachment) {
    const file = new File(
      [options.screenshotBlob],
      options.screenshotFileName ?? safeFileName(options.payload),
      {
        type: options.screenshotBlob.type || "image/png",
      },
    );
    const attachment = await options.onUploadAttachment(options.threadId, file);
    requestComposerInsert(options.threadId, markdown, [attachment]);
    return;
  }
  requestComposerInsert(options.threadId, markdown);
}
