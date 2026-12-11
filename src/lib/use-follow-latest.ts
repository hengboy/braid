import { type RefObject, useEffect, useRef } from "react";

/** Distance from the newest row still counted as "the reader is at the bottom". */
const FOLLOW_LATEST_SLACK = 4;

/** Keeps a scroll container on its newest row while the reader stays at the bottom. */
export function useFollowLatest<T extends HTMLElement>(
  scrollRef: RefObject<T | null>,
  resetKey: unknown,
): () => void {
  /** Whether the viewport should keep the newest row in view. */
  const followLatestRef = useRef(true);

  // A new scroll target reveals the newest row, so the viewport re-pins before
  // the next commit's scroll effect runs.
  useEffect(() => {
    followLatestRef.current = true;
  }, [resetKey]);

  // Keep the newest row in view while the reader follows it. The effect runs
  // after every render because measurement of a corrected row also moves the
  // true bottom; a reader who scrolled up stays where they are.
  useEffect(() => {
    const element = scrollRef.current;
    if (!element || !followLatestRef.current) {
      return;
    }
    const distance =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    // A render can arrive after a gesture settles (the virtualizer reports its
    // scroll state has stopped); only land on the newest row when it moved.
    if (Number.isNaN(distance) || distance > 1) {
      element.scrollTop = element.scrollHeight;
    }
  });

  /**
   * Re-pins the viewport only when the reader is truly at the bottom. A wider
   * "near the bottom" band let a short upward scroll be undone by the next
   * render, which read as the timeline jumping back down.
   */
  return () => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    const distance =
      element.scrollHeight - element.scrollTop - element.clientHeight;
    followLatestRef.current =
      Number.isNaN(distance) || distance <= FOLLOW_LATEST_SLACK;
  };
}
