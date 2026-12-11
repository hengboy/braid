import type { AttachmentInfo } from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { AttachmentChip } from "@/components/agentic/attachment-chip";

function attachmentFixture(
  overrides: Partial<AttachmentInfo> = {},
): AttachmentInfo {
  return {
    attachment_id: "att-1",
    thread_id: "thread-1",
    name: "notes.txt",
    mime_type: "text/plain",
    size_bytes: 11,
    sha256: "a".repeat(64),
    created_at: 1,
    ...overrides,
  };
}

describe("AttachmentChip", () => {
  it("renders a type label and a truncated name with the full name as title", () => {
    render(<AttachmentChip attachment={attachmentFixture()} />);

    const pill = screen.getByTitle("notes.txt");
    expect(pill).toHaveClass("rounded-full");
    expect(pill).toHaveTextContent("TXT");

    const name = screen.getByText("notes.txt");
    expect(name).toHaveClass("truncate");
    expect(name.className).toMatch(/max-w-/);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.queryByRole("link")).not.toBeInTheDocument();
  });

  it("falls back to the MIME subtype when the name has no extension", () => {
    render(
      <AttachmentChip
        attachment={attachmentFixture({
          name: "LICENSE",
          mime_type: "text/plain; charset=utf-8",
        })}
      />,
    );

    expect(screen.getByTitle("LICENSE")).toHaveTextContent("PLAIN");
  });

  it("fetches an image thumbnail, opens the lightbox and revokes on unmount", async () => {
    const user = userEvent.setup();
    vi.mocked(URL.createObjectURL).mockReturnValue("blob:thumb-1");
    const revoke = vi.mocked(URL.revokeObjectURL);
    const getBlob = vi.fn(async () => new Blob(["png"], { type: "image/png" }));
    const onOpenAttachment = vi.fn();
    const mounted = render(
      <AttachmentChip
        attachment={attachmentFixture({
          name: "shot.png",
          mime_type: "image/png",
        })}
        getBlob={getBlob}
        onOpenAttachment={onOpenAttachment}
      />,
    );

    expect(getBlob).toHaveBeenCalledWith("att-1");
    await waitFor(() =>
      expect(screen.getByRole("img", { name: "shot.png" })).toHaveAttribute(
        "src",
        "blob:thumb-1",
      ),
    );
    expect(URL.createObjectURL).toHaveBeenCalled();

    await user.click(
      screen.getByRole("button", { name: "Open image shot.png" }),
    );
    const dialog = await screen.findByRole("dialog", {
      name: "Image: shot.png",
    });
    expect(
      within(dialog).getByRole("img", { name: "shot.png" }),
    ).toHaveAttribute("src", "blob:thumb-1");
    expect(onOpenAttachment).not.toHaveBeenCalled();

    mounted.unmount();
    expect(revoke).toHaveBeenCalledWith("blob:thumb-1");
  });

  it("keeps a labelled placeholder when the thumbnail fetch fails", async () => {
    const getBlob = vi.fn(async () => {
      throw new Error("missing blob");
    });
    render(
      <AttachmentChip
        attachment={attachmentFixture({
          name: "broken.png",
          mime_type: "image/png",
        })}
        getBlob={getBlob}
      />,
    );

    const placeholder = screen.getByRole("img", { name: "broken.png" });
    expect(placeholder).toHaveAttribute("title", "Loading thumbnail");
    await waitFor(() =>
      expect(placeholder).toHaveAttribute("title", "Thumbnail unavailable"),
    );
    expect(
      screen.queryByRole("button", { name: "Open image broken.png" }),
    ).not.toBeInTheDocument();
  });

  it("renders a remove control only when onRemove is supplied", async () => {
    const user = userEvent.setup();
    const onRemove = vi.fn();
    const onOpenAttachment = vi.fn();
    const attachment = attachmentFixture();
    const { rerender } = render(
      <AttachmentChip
        attachment={attachment}
        onRemove={onRemove}
        onOpenAttachment={onOpenAttachment}
      />,
    );

    const remove = screen.getByRole("button", { name: "Remove notes.txt" });
    expect(remove).toHaveAttribute("title", "Remove attachment");
    await user.click(remove);
    expect(onRemove).toHaveBeenCalledWith(attachment);
    expect(onOpenAttachment).not.toHaveBeenCalled();

    rerender(<AttachmentChip attachment={attachment} />);
    expect(
      screen.queryByRole("button", { name: "Remove notes.txt" }),
    ).not.toBeInTheDocument();
  });

  it("opens non-image attachments through onOpenAttachment", async () => {
    const user = userEvent.setup();
    const onOpenAttachment = vi.fn();
    const attachment = attachmentFixture();
    render(
      <AttachmentChip
        attachment={attachment}
        onOpenAttachment={onOpenAttachment}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Open notes.txt" }));
    expect(onOpenAttachment).toHaveBeenCalledWith(attachment);
  });
});
