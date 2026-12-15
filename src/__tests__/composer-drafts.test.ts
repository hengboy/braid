import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import {
  clearThreadDraft,
  readThreadDraft,
  useThreadDraftIds,
  writeThreadDraft,
} from "../features/thread/composer-drafts";

const STORAGE_KEY = "braid.composer-drafts";

describe("composer drafts", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("notifies only when a conversation gains or loses its draft", () => {
    const { result } = renderHook(() => useThreadDraftIds());
    expect(result.current.size).toBe(0);

    act(() => writeThreadDraft("thread-a", "half"));
    expect(result.current.has("thread-a")).toBe(true);
    const firstSnapshot = result.current;

    act(() => writeThreadDraft("thread-a", "half typed"));
    // Editing the text rewrites the entry without changing the id set.
    expect(result.current).toBe(firstSnapshot);
    expect(readThreadDraft("thread-a")).toBe("half typed");

    act(() => clearThreadDraft("thread-a"));
    expect(result.current.has("thread-a")).toBe(false);
    expect(readThreadDraft("thread-a")).toBe("");
  });

  it("drops a blank draft and ignores malformed storage", () => {
    writeThreadDraft("thread-b", "hello");
    writeThreadDraft("thread-b", "   ");
    expect(readThreadDraft("thread-b")).toBe("");

    localStorage.setItem(STORAGE_KEY, "{not json");
    expect(readThreadDraft("thread-b")).toBe("");

    localStorage.setItem(STORAGE_KEY, JSON.stringify({ "thread-c": 42 }));
    expect(readThreadDraft("thread-c")).toBe("");

    writeThreadDraft("thread-c", "recovered");
    expect(readThreadDraft("thread-c")).toBe("recovered");
  });
});
