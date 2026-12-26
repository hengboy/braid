import type { WheelEvent as ReactWheelEvent } from "react";

/** Forwards a vertical wheel gesture from a timeline control to the scroller. */
export function forwardVerticalWheel<T extends HTMLElement>(
  event: ReactWheelEvent<T>,
  scroller: HTMLElement | null,
): void {
  if (!scroller || event.ctrlKey || event.deltaY === 0) {
    return;
  }
  const unit =
    event.deltaMode === 1
      ? 16
      : event.deltaMode === 2
        ? scroller.clientHeight
        : 1;
  scroller.scrollBy({ top: event.deltaY * unit });
}
