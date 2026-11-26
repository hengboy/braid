import { cn } from "../../lib/utils";

export type MessageAuthor = "user" | "assistant";

export type MessageBubbleProps = {
  author: MessageAuthor;
  text: string;
};

/** One timeline message rendered from Braid's own turn model. */
export function MessageBubble({ author, text }: MessageBubbleProps) {
  return (
    <article
      className={cn(
        "flex flex-col gap-1 rounded-lg border px-3 py-2",
        author === "user"
          ? "border-blue-200 bg-blue-50"
          : "border-zinc-200 bg-white",
      )}
    >
      <span className="text-xs font-medium text-zinc-500">
        {author === "user" ? "You" : "Agent"}
      </span>
      <p className="whitespace-pre-wrap text-sm text-zinc-900">{text}</p>
    </article>
  );
}
