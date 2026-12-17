import { X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useT } from "@/lib/i18n";
import { useResolvedTheme } from "@/lib/theme";
import {
  prefersReducedMotion,
  renderFrostTexture,
  SnowEngine,
} from "./snow-engine";

/** Label of the hover dismissal control, shared with its tooltip and tests. */
export const SEASONAL_EFFECTS_DISMISS_LABEL = "Hide Seasonal Effects";

/** Duration of the fade-out that precedes a full unmount. */
const FADE_OUT_MS = 320;

/** Debounce before the static frost layer re-measures after a resize. */
const RESIZE_DEBOUNCE_MS = 100;

/** Top-right corner hit zone of the composer card, in CSS pixels. */
const CORNER_HOVER_WIDTH = 72;
const CORNER_HOVER_HEIGHT = 48;
/** Extra reach upward so the floating dismissal button stays hoverable. */
const CORNER_HOVER_RISE = 56;

/**
 * Tracks `(prefers-reduced-motion: reduce)` live, following the same
 * `matchMedia` pattern the composer already uses for its compact viewport. A
 * missing media-query API reads as "no preference" instead of throwing.
 */
export function usePrefersReducedMotion(): boolean {
  const query = "(prefers-reduced-motion: reduce)";
  const [reduced, setReduced] = useState(prefersReducedMotion);
  useEffect(() => {
    if (
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return;
    }
    const list = window.matchMedia(query);
    setReduced(list.matches);
    const onChange = (event: MediaQueryListEvent) => setReduced(event.matches);
    list.addEventListener("change", onChange);
    return () => list.removeEventListener("change", onChange);
  }, []);
  return reduced;
}

/**
 * Keeps the effect mounted for one fade-out after it is switched off, then
 * unmounts it so no canvas, frame loop or observer survives the disabled state.
 */
function useFadeOutMount(enabled: boolean): {
  mounted: boolean;
  exiting: boolean;
} {
  const [mounted, setMounted] = useState(enabled);
  const [exiting, setExiting] = useState(false);

  useEffect(() => {
    if (enabled) {
      setMounted(true);
      setExiting(false);
      return;
    }
    setExiting(true);
    const timer = setTimeout(() => setMounted(false), FADE_OUT_MS);
    return () => clearTimeout(timer);
  }, [enabled]);

  return { mounted, exiting };
}

export type ComposerSeasonalEffectProps = {
  /** Whether the seasonal decoration is on; omitted means on. */
  enabled?: boolean;
  /** Persists the dismissal the corner control asks for. */
  onDisable?: () => void;
};

/**
 * The composer's seasonal decoration: one local snowfall canvas above the card,
 * one static snow cap that hugs its top edge, and the corner dismissal control.
 * The frost inside the card is a separate clipped layer, because the composer's
 * form must never clip the menus that open upward from it.
 *
 * Every layer paints at a negative z inside the composer column's isolated
 * stacking context, so the queue bar, the pending-question panels, the form and
 * its upward menus all stay above the decoration instead of beneath it.
 *
 * Once the fade-out ends the layers are replaced by `null`, so the disabled
 * state keeps no canvas, frame loop, observer or media-query listener alive.
 */
export function ComposerSeasonalEffect({
  enabled = true,
  onDisable,
}: ComposerSeasonalEffectProps) {
  const { mounted, exiting } = useFadeOutMount(enabled);
  if (!mounted) {
    return null;
  }
  return <SeasonalLayers exiting={exiting} onDisable={onDisable} />;
}

function SeasonalLayers({
  exiting,
  onDisable,
}: {
  exiting: boolean;
  onDisable?: () => void;
}) {
  const t = useT();
  const theme = useResolvedTheme();
  const reducedMotion = usePrefersReducedMotion();
  const stageRef = useRef<HTMLDivElement | null>(null);
  const snowRef = useRef<HTMLCanvasElement | null>(null);
  const capRef = useRef<HTMLCanvasElement | null>(null);
  const engineRef = useRef<SnowEngine | null>(null);
  // The engine outlives a theme or motion change, so its setters read the
  // latest value from refs instead of rebuilding the particle pool.
  const themeRef = useRef(theme);
  const reducedMotionRef = useRef(reducedMotion);
  const [cornerHovered, setCornerHovered] = useState(false);

  useEffect(() => {
    if (!onDisable) {
      return;
    }
    const stage = stageRef.current;
    const form = stage?.parentElement?.querySelector("form");
    if (!stage || !form) {
      return;
    }
    const update = (event: MouseEvent | PointerEvent) => {
      const rect = form.getBoundingClientRect();
      const inCorner =
        event.clientX >= rect.right - CORNER_HOVER_WIDTH &&
        event.clientX <= rect.right &&
        event.clientY >= rect.top - CORNER_HOVER_RISE &&
        event.clientY <= rect.top + CORNER_HOVER_HEIGHT;
      setCornerHovered((current) =>
        current === inCorner ? current : inCorner,
      );
    };
    const hide = () => setCornerHovered(false);
    document.addEventListener("mousemove", update);
    document.addEventListener("pointermove", update);
    document.documentElement.addEventListener("mouseleave", hide);
    document.documentElement.addEventListener("pointerleave", hide);
    window.addEventListener("blur", hide);
    return () => {
      document.removeEventListener("mousemove", update);
      document.removeEventListener("pointermove", update);
      document.documentElement.removeEventListener("mouseleave", hide);
      document.documentElement.removeEventListener("pointerleave", hide);
      window.removeEventListener("blur", hide);
    };
  }, [onDisable]);

  useEffect(() => {
    const stage = stageRef.current;
    const snowCanvas = snowRef.current;
    const capCanvas = capRef.current;
    if (!stage || !snowCanvas || !capCanvas) {
      return;
    }
    const form = stage.parentElement?.querySelector("form");
    if (!form) {
      return;
    }
    const engine = new SnowEngine({
      stage,
      snowCanvas,
      capCanvas,
      form,
      theme: themeRef.current,
      reducedMotion: reducedMotionRef.current,
    });
    engineRef.current = engine;
    return () => {
      engine.destroy();
      engineRef.current = null;
    };
  }, []);

  useEffect(() => {
    themeRef.current = theme;
    engineRef.current?.setTheme(theme);
  }, [theme]);

  useEffect(() => {
    reducedMotionRef.current = reducedMotion;
    engineRef.current?.setReducedMotion(reducedMotion);
  }, [reducedMotion]);

  return (
    <>
      <div
        ref={stageRef}
        aria-hidden="true"
        data-composer-seasonal-stage={theme}
        data-hidden={exiting ? "true" : undefined}
        className="composer-seasonal-stage pointer-events-none absolute -inset-x-6 z-[-10] h-[152px]"
        style={{ bottom: "calc(100% - 14px)" }}
      >
        <canvas ref={snowRef} className="block size-full" />
      </div>
      <div
        aria-hidden="true"
        data-composer-seasonal-cap={theme}
        data-hidden={exiting ? "true" : undefined}
        className="composer-seasonal-cap pointer-events-none absolute inset-x-0 z-[-10] h-[18px]"
        style={{ bottom: "calc(100% - 6px)" }}
      >
        <canvas ref={capRef} className="block size-full" />
      </div>
      {onDisable ? (
        <div
          data-composer-seasonal-dismiss={theme}
          data-hidden={exiting ? "true" : undefined}
          data-revealed={cornerHovered ? "true" : undefined}
          className="composer-seasonal-dismiss absolute right-0.5 z-[-1] flex flex-col-reverse items-end gap-1.5"
          style={{ bottom: "calc(100% + 22px)" }}
        >
          <button
            type="button"
            aria-label={t(SEASONAL_EFFECTS_DISMISS_LABEL)}
            className="composer-seasonal-dismiss-btn inline-flex size-6 items-center justify-center rounded-full border"
            onClick={() => onDisable()}
          >
            <X aria-hidden="true" className="size-3" />
          </button>
          <span role="tooltip" className="composer-seasonal-tooltip">
            {t(SEASONAL_EFFECTS_DISMISS_LABEL)}
          </span>
        </div>
      ) : null}
    </>
  );
}

export type ComposerFrostLayerProps = {
  /** Whether the seasonal decoration is on; omitted means on. */
  enabled?: boolean;
};

/**
 * The frost texture inside the composer card. It owns the only clipped box, so
 * the card itself keeps its overflowing `z-30` menus while the crystals stay
 * inside the `rounded-xl` border.
 */
export function ComposerFrostLayer({
  enabled = true,
}: ComposerFrostLayerProps) {
  const { mounted, exiting } = useFadeOutMount(enabled);
  if (!mounted) {
    return null;
  }
  return <FrostTexture exiting={exiting} />;
}

function FrostTexture({ exiting }: { exiting: boolean }) {
  const theme = useResolvedTheme();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const host = hostRef.current;
    const canvas = canvasRef.current;
    if (!host || !canvas || typeof window === "undefined") {
      return;
    }
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const draw = () => {
      const rect = host.getBoundingClientRect();
      renderFrostTexture(
        canvas,
        Math.max(1, rect.width),
        Math.max(1, rect.height),
        dpr,
        theme,
      );
    };
    draw();

    if (typeof ResizeObserver !== "function") {
      return;
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    const observer = new ResizeObserver(() => {
      if (timer !== null) {
        clearTimeout(timer);
      }
      timer = setTimeout(() => {
        timer = null;
        draw();
      }, RESIZE_DEBOUNCE_MS);
    });
    observer.observe(host);
    return () => {
      if (timer !== null) {
        clearTimeout(timer);
      }
      observer.disconnect();
    };
  }, [theme]);

  return (
    <div
      ref={hostRef}
      aria-hidden="true"
      data-composer-frost={theme}
      data-hidden={exiting ? "true" : undefined}
      className="composer-frost pointer-events-none absolute inset-0 z-0 overflow-hidden rounded-[inherit]"
    >
      <canvas ref={canvasRef} className="block size-full" />
    </div>
  );
}
