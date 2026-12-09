import { useEffect, useRef } from "react";

type EscapeLayer = (event: KeyboardEvent) => void;

const layers: EscapeLayer[] = [];
let listenerInstalled = false;

/**
 * One owner for Escape dismissal across non-modal surfaces.
 *
 * A layer registers while it is open and the stack dismisses the last
 * registered layer first, so one Escape closes only the topmost surface. A
 * modal, menu or popover that handles the same keydown and calls
 * `preventDefault` wins, because the stack decides on a microtask after every
 * listener on the event has run. Register here instead of adding another
 * `document` keydown listener, so adding a surface never requires editing a
 * precedence list in another component.
 */
export function useEscapeDismiss(
  active: boolean,
  dismiss: (event: KeyboardEvent) => void,
): void {
  const dismissRef = useRef(dismiss);
  dismissRef.current = dismiss;

  useEffect(() => {
    if (!active) {
      return;
    }
    const layer: EscapeLayer = (event) => dismissRef.current(event);
    layers.push(layer);
    installListener();
    return () => {
      const index = layers.lastIndexOf(layer);
      if (index >= 0) {
        layers.splice(index, 1);
      }
    };
  }, [active]);
}

function installListener(): void {
  if (listenerInstalled) {
    return;
  }
  listenerInstalled = true;
  document.addEventListener("keydown", onKeyDown);
}

function onKeyDown(event: KeyboardEvent): void {
  if (event.key !== "Escape") {
    return;
  }
  // A modal or menu closes itself during dispatch and calls `preventDefault`;
  // deciding afterwards is what keeps one Escape from also closing a lower
  // layer, regardless of which listener the browser registered first.
  queueMicrotask(() => {
    if (event.defaultPrevented) {
      return;
    }
    const layer = layers[layers.length - 1];
    if (!layer) {
      return;
    }
    layer(event);
    event.preventDefault();
  });
}
