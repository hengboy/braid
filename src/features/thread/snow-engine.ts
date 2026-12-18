/**
 * Canvas renderer behind the composer's seasonal snow effect.
 *
 * The visual weight is split between static layers and one dynamic layer so the
 * animation loop never repaints a ridge or a frost crystal:
 *
 * - The top-edge snow cap and the four frost corners are drawn once into their
 *   own offscreen canvases with a deterministic PRNG, so a resize or a theme
 *   change redraws the same shape instead of a new random one.
 * - The four snowflake sizes are baked into an offscreen sprite atlas at startup
 *   and on every theme change, so the loop only calls `clearRect` and
 *   `drawImage`. It never touches `shadowBlur` or `createRadialGradient`.
 * - Particles live in a pre-allocated pool, so a recycled flake reuses its
 *   object and a long run allocates nothing.
 *
 * All work is skipped when the document is hidden, the composer leaves the
 * viewport or the canvas has no 2D context, which also keeps jsdom tests from
 * failing on a missing renderer.
 */

/** The resolved workbench theme that selects one of the two palettes. */
export type SnowTheme = "dark" | "light";

/** One seasonal colour set; both themes are tuned independently. */
type SnowPalette = {
  readonly flakeCore: string;
  readonly flakeMid: string;
  readonly flakeEdge: string;
  readonly flakeAlphaMul: number;
  readonly capTop: string;
  readonly capMid: string;
  readonly capBottom: string;
  readonly capStroke: string;
  readonly capRimHighlight: string;
  readonly frostMistInner: string;
  readonly frostMistMid: string;
  readonly frostNeedle: string;
  readonly frostNeedleBright: string;
  readonly frostSpeck: string;
};

/**
 * Dark is a cold winter night: a white flake core over an icy halo, a blue-white
 * snow body and silver frost needles. Light is a clear winter day: the same
 * white core is wrapped in a saturated cold blue so it stays visible on a white
 * card, and the frost turns into blue window crystals instead of white-on-white.
 */
const SNOW_PALETTES: Readonly<Record<SnowTheme, SnowPalette>> = {
  dark: {
    flakeCore: "rgba(255, 255, 255, 1)",
    flakeMid: "rgba(226, 240, 255, 0.72)",
    flakeEdge: "rgba(186, 218, 255, 0)",
    flakeAlphaMul: 0.92,
    capTop: "#f5f9ff",
    capMid: "#dce9fb",
    capBottom: "#bdd4f4",
    capStroke: "rgba(255, 255, 255, 0.45)",
    capRimHighlight: "rgba(255, 255, 255, 0.75)",
    frostMistInner: "rgba(220, 236, 255, 0.16)",
    frostMistMid: "rgba(200, 224, 255, 0.06)",
    frostNeedle: "rgba(232, 243, 255, 0.34)",
    frostNeedleBright: "rgba(255, 255, 255, 0.56)",
    frostSpeck: "rgba(235, 245, 255, 0.52)",
  },
  light: {
    flakeCore: "rgba(255, 255, 255, 0.98)",
    flakeMid: "rgba(108, 166, 232, 0.78)",
    flakeEdge: "rgba(74, 144, 226, 0)",
    flakeAlphaMul: 0.95,
    capTop: "#ffffff",
    capMid: "#eef6ff",
    capBottom: "#d8e9fc",
    capStroke: "rgba(104, 158, 222, 0.58)",
    capRimHighlight: "rgba(255, 255, 255, 0.95)",
    frostMistInner: "rgba(116, 174, 238, 0.22)",
    frostMistMid: "rgba(136, 188, 244, 0.08)",
    frostNeedle: "rgba(78, 142, 214, 0.34)",
    frostNeedleBright: "rgba(110, 170, 235, 0.52)",
    frostSpeck: "rgba(86, 150, 222, 0.46)",
  },
};

/** Deterministic seed of both static layers, so the border never reshuffles. */
const STATIC_SEED = 20261215;

/** Logical snowflake sizes baked into the sprite atlas, far to near. */
const SPRITE_SIZES = [12, 16, 20, 26] as const;

/** Height of the top-edge snow cap layer in CSS pixels. */
const SNOW_CAP_HEIGHT = 18;

/** Fixed particle pool; the default density is well below its ceiling. */
const MAX_POOL = 80;

/** Gentle default density, trimmed to keep main-thread paint cost low. */
const TARGET_COUNT = 28;

/**
 * Drawing is capped at 30fps, keeping spinners smooth while snow is on. The
 * ~2ms tolerance keeps ~60Hz rAF timestamps whose two-frame gap lands slightly
 * under 33.33ms (e.g. 33.2ms) from being skipped to every third frame, while
 * 16.7ms frames still skip.
 */
const SNOW_MAX_FPS = 30;
const MIN_FRAME_INTERVAL_MS = 1000 / SNOW_MAX_FPS - 2;

/** Longest step accepted per frame, so a stalled tab never teleports flakes. */
const MAX_DELTA_SECONDS = 0.06;

/** Debounce applied before the static layers re-measure after a resize. */
const RESIZE_DEBOUNCE_MS = 100;

/** Seeded PRNG; the same seed always produces the same frost and ridge. */
function mulberry32(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Reduced-motion state of the document, false when the API is unavailable. */
export function prefersReducedMotion(): boolean {
  if (
    typeof window === "undefined" ||
    typeof window.matchMedia !== "function"
  ) {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

function requestFrame(callback: FrameRequestCallback): number | null {
  if (
    typeof window === "undefined" ||
    typeof window.requestAnimationFrame !== "function"
  ) {
    return null;
  }
  return window.requestAnimationFrame(callback);
}

function cancelFrame(handle: number): void {
  if (
    typeof window === "undefined" ||
    typeof window.cancelAnimationFrame !== "function"
  ) {
    return;
  }
  window.cancelAnimationFrame(handle);
}

/**
 * Bakes the four snowflake sprites once. A missing 2D context yields an empty
 * atlas, which keeps the engine dormant without throwing.
 */
function buildSnowSprites(palette: SnowPalette): HTMLCanvasElement[] {
  if (typeof document === "undefined") {
    return [];
  }
  const sprites: HTMLCanvasElement[] = [];
  for (let index = 0; index < SPRITE_SIZES.length; index += 1) {
    const size = SPRITE_SIZES[index];
    const canvas = document.createElement("canvas");
    canvas.width = size;
    canvas.height = size;
    const context = canvas.getContext("2d");
    if (!context) {
      return [];
    }
    const half = size / 2;
    const gradient = context.createRadialGradient(
      half,
      half,
      0,
      half,
      half,
      half,
    );
    gradient.addColorStop(0, palette.flakeCore);
    gradient.addColorStop(index === 0 ? 0.38 : 0.44, palette.flakeMid);
    gradient.addColorStop(1, palette.flakeEdge);
    context.fillStyle = gradient;
    context.beginPath();
    context.arc(half, half, half, 0, Math.PI * 2);
    context.fill();
    sprites.push(canvas);
  }
  return sprites;
}

/**
 * Height of the organic snow ridge at a normalized x between 0 and 1. The two
 * ends taper through a smoothstep so the layer meets the `rounded-xl` corners
 * instead of being cut off, and three harmonics keep the ridge from looking
 * mechanical.
 */
function snowCapHeightAt(normX: number): number {
  const edgeLeft = Math.min(1, Math.max(0, normX / 0.045));
  const edgeRight = Math.min(1, Math.max(0, (1 - normX) / 0.045));
  const taperLeft = edgeLeft * edgeLeft * (3 - 2 * edgeLeft);
  const taperRight = edgeRight * edgeRight * (3 - 2 * edgeRight);
  const taper = Math.min(taperLeft, taperRight);
  const ridge =
    7.6 +
    Math.sin(normX * Math.PI * 5.2 + 0.6) * 1.45 +
    Math.sin(normX * Math.PI * 11.8 + 2.1) * 0.85 +
    Math.sin(normX * Math.PI * 23.0 + 0.3) * 0.42;
  return ridge * taper;
}

/**
 * Draws the static top-edge snow cap: a soft white body with a rim stroke, so
 * light mode keeps a crisp blue edge against the white composer.
 */
function renderSnowCap(
  canvas: HTMLCanvasElement,
  width: number,
  height: number,
  dpr: number,
  theme: SnowTheme,
): void {
  const palette = SNOW_PALETTES[theme];
  const safeWidth = Math.max(1, width);
  canvas.width = Math.max(1, Math.round(safeWidth * dpr));
  canvas.height = Math.max(1, Math.round(height * dpr));
  const context = canvas.getContext("2d");
  if (!context) {
    return;
  }
  context.setTransform(dpr, 0, 0, dpr, 0, 0);
  context.clearRect(0, 0, safeWidth, height);

  const baseY = height - 4;
  const step = 4;
  const inset = 6;
  const usableWidth = Math.max(20, safeWidth - inset * 2);

  context.beginPath();
  context.moveTo(inset, baseY + 3);
  context.quadraticCurveTo(inset + 2, baseY - 1, inset + 7, baseY - 2);
  for (let x = inset; x <= safeWidth - inset; x += step) {
    const norm = (x - inset) / usableWidth;
    context.lineTo(x, baseY - snowCapHeightAt(norm));
  }
  context.lineTo(safeWidth - inset, baseY - snowCapHeightAt(1));
  context.quadraticCurveTo(
    safeWidth - inset - 2,
    baseY - 1,
    safeWidth - inset,
    baseY + 3,
  );
  context.lineTo(safeWidth - inset - 10, baseY + 1.4);
  context.lineTo(inset + 10, baseY + 1.4);
  context.closePath();

  const fill = context.createLinearGradient(0, baseY - 11, 0, baseY + 2);
  fill.addColorStop(0, palette.capTop);
  fill.addColorStop(0.58, palette.capMid);
  fill.addColorStop(1, palette.capBottom);
  context.fillStyle = fill;
  context.fill();

  context.beginPath();
  for (let x = inset + 3; x <= safeWidth - inset - 3; x += step) {
    const norm = (x - inset) / usableWidth;
    const y = baseY - snowCapHeightAt(norm);
    if (x === inset + 3) {
      context.moveTo(x, y);
    } else {
      context.lineTo(x, y);
    }
  }
  context.strokeStyle = palette.capStroke;
  context.lineWidth = theme === "light" ? 1.15 : 0.9;
  context.stroke();

  context.beginPath();
  for (let x = inset + 12; x <= safeWidth - inset - 12; x += step) {
    const norm = (x - inset) / usableWidth;
    const y = baseY - snowCapHeightAt(norm) + 1.1;
    if (x === inset + 12) {
      context.moveTo(x, y);
    } else {
      context.lineTo(x, y);
    }
  }
  context.strokeStyle = palette.capRimHighlight;
  context.lineWidth = 0.8;
  context.stroke();
}

/** One corner's frost: a mist base, forked needles and fine frozen specks. */
function drawFrostCorner(
  context: CanvasRenderingContext2D,
  originX: number,
  originY: number,
  dirX: number,
  dirY: number,
  radiusX: number,
  radiusY: number,
  intensity: number,
  palette: SnowPalette,
  random: () => number,
): void {
  context.save();

  const maxRadius = Math.max(1, radiusX, radiusY);
  context.save();
  context.translate(originX, originY);
  context.scale(radiusX / maxRadius, radiusY / maxRadius);
  const mist = context.createRadialGradient(0, 0, 2, 0, 0, maxRadius);
  mist.addColorStop(0, palette.frostMistInner);
  mist.addColorStop(0.45, palette.frostMistMid);
  mist.addColorStop(1, "rgba(0,0,0,0)");
  context.fillStyle = mist;
  context.beginPath();
  context.arc(0, 0, maxRadius, 0, Math.PI * 2);
  context.fill();
  context.restore();

  const needleCount = Math.round(18 * intensity);
  context.lineCap = "round";
  for (let index = 0; index < needleCount; index += 1) {
    const onHorizontal = random() > 0.35;
    const edgeOffset = random() ** 1.45;
    const startX = onHorizontal
      ? originX + dirX * edgeOffset * radiusX * 0.88
      : originX + dirX * (random() * 10);
    const startY = onHorizontal
      ? originY + dirY * (random() * 8)
      : originY + dirY * edgeOffset * radiusY * 0.85;

    const baseAngle = Math.atan2(
      dirY * (0.45 + random() * 0.85),
      dirX * (0.35 + random() * 0.95),
    );
    const length = (14 + random() * 34) * (1 - edgeOffset * 0.55) * intensity;
    const endX = startX + Math.cos(baseAngle) * length;
    const endY = startY + Math.sin(baseAngle) * length;

    const needle = context.createLinearGradient(startX, startY, endX, endY);
    needle.addColorStop(
      0,
      random() > 0.65 ? palette.frostNeedleBright : palette.frostNeedle,
    );
    needle.addColorStop(1, "rgba(255,255,255,0)");
    context.strokeStyle = needle;
    context.lineWidth = 0.55 + random() * 0.65;
    context.beginPath();
    context.moveTo(startX, startY);
    context.lineTo(endX, endY);
    context.stroke();

    const branchCount = 1 + Math.floor(random() * 2);
    for (let branch = 0; branch < branchCount; branch += 1) {
      const along = 0.25 + random() * 0.5;
      const branchX = startX + (endX - startX) * along;
      const branchY = startY + (endY - startY) * along;
      const side = random() > 0.5 ? 1 : -1;
      const branchAngle = baseAngle + side * (0.45 + random() * 0.45);
      const branchLength = length * (0.22 + random() * 0.28);
      context.lineWidth = 0.45;
      context.beginPath();
      context.moveTo(branchX, branchY);
      context.lineTo(
        branchX + Math.cos(branchAngle) * branchLength,
        branchY + Math.sin(branchAngle) * branchLength,
      );
      context.stroke();
    }
  }

  const speckCount = Math.round(130 * intensity);
  context.fillStyle = palette.frostSpeck;
  for (let index = 0; index < speckCount; index += 1) {
    const u = random() ** 1.65;
    const v = random() ** 1.55;
    const pointX = originX + dirX * u * radiusX;
    const pointY = originY + dirY * v * radiusY;
    const distance = Math.hypot(
      (pointX - originX) / Math.max(1, radiusX),
      (pointY - originY) / Math.max(1, radiusY),
    );
    if (distance > 1) {
      continue;
    }
    context.globalAlpha = (1 - distance) * (0.28 + random() * 0.62);
    context.beginPath();
    context.arc(pointX, pointY, 0.45 + random() * 0.95, 0, Math.PI * 2);
    context.fill();
  }

  context.restore();
}

/**
 * Draws the static frost layer of the composer's inner corners. The top-right
 * corner is the main crystal, the bottom-left answers it, and the two other
 * corners stay a light accent, matching the reviewed reference.
 */
export function renderFrostTexture(
  canvas: HTMLCanvasElement,
  width: number,
  height: number,
  dpr: number,
  theme: SnowTheme,
): void {
  const palette = SNOW_PALETTES[theme];
  const safeWidth = Math.max(1, width);
  const safeHeight = Math.max(1, height);
  canvas.width = Math.max(1, Math.round(safeWidth * dpr));
  canvas.height = Math.max(1, Math.round(safeHeight * dpr));
  const context = canvas.getContext("2d");
  if (!context) {
    return;
  }
  context.setTransform(dpr, 0, 0, dpr, 0, 0);
  context.clearRect(0, 0, safeWidth, safeHeight);

  const random = mulberry32(STATIC_SEED);
  drawFrostCorner(
    context,
    safeWidth,
    0,
    -1,
    1,
    Math.min(210, safeWidth * 0.3),
    Math.min(110, safeHeight * 0.96),
    1.15,
    palette,
    random,
  );
  drawFrostCorner(
    context,
    0,
    safeHeight,
    1,
    -1,
    Math.min(125, safeWidth * 0.18),
    Math.min(72, safeHeight * 0.78),
    0.72,
    palette,
    random,
  );
  drawFrostCorner(
    context,
    0,
    0,
    1,
    1,
    Math.min(72, safeWidth * 0.11),
    Math.min(44, safeHeight * 0.48),
    0.36,
    palette,
    random,
  );
  drawFrostCorner(
    context,
    safeWidth,
    safeHeight,
    -1,
    -1,
    Math.min(96, safeWidth * 0.14),
    Math.min(54, safeHeight * 0.56),
    0.48,
    palette,
    random,
  );
}

type SnowParticle = {
  x: number;
  y: number;
  vy: number;
  vxBase: number;
  swayAmp: number;
  swayFreq: number;
  phase: number;
  size: number;
  spriteIndex: number;
  baseAlpha: number;
  melting: number;
};

function createParticle(): SnowParticle {
  return {
    x: 0,
    y: 0,
    vy: 20,
    vxBase: 0,
    swayAmp: 10,
    swayFreq: 1,
    phase: 0,
    size: 4,
    spriteIndex: 1,
    baseAlpha: 0.7,
    melting: 0,
  };
}

export type SnowEngineOptions = {
  /** The element that sizes the snowfall canvas. */
  stage: HTMLElement;
  snowCanvas: HTMLCanvasElement;
  capCanvas: HTMLCanvasElement;
  /** The composer card; it supplies the cap width and the viewport target. */
  form: HTMLElement;
  theme: SnowTheme;
  /** Starts paused while keeping the static layers, for reduced motion. */
  reducedMotion?: boolean;
};

/**
 * The dynamic snowfall loop. Construction also draws the static cap, seeds the
 * particle pool and starts whichever observers the environment offers.
 */
export class SnowEngine {
  private readonly stage: HTMLElement;
  private readonly snowCanvas: HTMLCanvasElement;
  private readonly capCanvas: HTMLCanvasElement;
  private readonly form: HTMLElement;
  private readonly snowContext: CanvasRenderingContext2D | null;
  private readonly pool: SnowParticle[] = [];
  private sprites: HTMLCanvasElement[];
  private theme: SnowTheme;
  private reducedMotion: boolean;
  private width = 0;
  private height = 0;
  private dpr = 1;
  private rafId: number | null = null;
  private lastTimestamp = 0;
  private clock = 0;
  private pageVisible: boolean;
  private inView = true;
  private resizeTimer: ReturnType<typeof setTimeout> | null = null;
  private resizeObserver: ResizeObserver | null = null;
  private intersectionObserver: IntersectionObserver | null = null;
  private visibilityHandler: (() => void) | null = null;
  private destroyed = false;

  constructor(options: SnowEngineOptions) {
    this.stage = options.stage;
    this.snowCanvas = options.snowCanvas;
    this.capCanvas = options.capCanvas;
    this.form = options.form;
    this.theme = options.theme;
    this.reducedMotion = options.reducedMotion ?? false;
    this.snowContext = this.snowCanvas.getContext("2d", { alpha: true });
    this.sprites = buildSnowSprites(SNOW_PALETTES[this.theme]);
    this.pageVisible =
      typeof document === "undefined" ? false : !document.hidden;

    for (let index = 0; index < MAX_POOL; index += 1) {
      this.pool.push(createParticle());
    }

    this.measureAndRenderStatic();
    this.seedParticles();
    this.bindObservers();
    this.syncLoopState();
  }

  /** Applies a new palette and redraws the baked sprites and static layers. */
  setTheme(theme: SnowTheme): void {
    if (this.destroyed || this.theme === theme) {
      return;
    }
    this.theme = theme;
    this.sprites = buildSnowSprites(SNOW_PALETTES[theme]);
    this.measureAndRenderStatic();
  }

  /** Pauses or resumes the loop; the static snow cap and frost stay painted. */
  setReducedMotion(reduced: boolean): void {
    if (this.destroyed || this.reducedMotion === reduced) {
      return;
    }
    this.reducedMotion = reduced;
    if (reduced) {
      this.clearSnowfall();
    }
    this.syncLoopState();
  }

  /** Releases the frame loop, every listener and every observer exactly once. */
  destroy(): void {
    if (this.destroyed) {
      return;
    }
    this.destroyed = true;
    if (this.rafId !== null) {
      cancelFrame(this.rafId);
      this.rafId = null;
    }
    if (this.resizeTimer !== null) {
      clearTimeout(this.resizeTimer);
      this.resizeTimer = null;
    }
    if (this.visibilityHandler && typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", this.visibilityHandler);
      this.visibilityHandler = null;
    }
    this.intersectionObserver?.disconnect();
    this.intersectionObserver = null;
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.sprites = [];
  }

  private clearSnowfall(): void {
    this.snowContext?.clearRect(0, 0, this.width, this.height);
  }

  private seedParticles(): void {
    for (const particle of this.pool) {
      this.resetParticle(particle, true);
    }
  }

  private resetParticle(particle: SnowParticle, randomY: boolean): void {
    // Three depth layers: 42% far, 38% middle, 20% near.
    const roll = Math.random();
    let layer = 1;
    if (roll < 0.42) {
      layer = 0;
    } else if (roll > 0.8) {
      layer = 2;
    }

    particle.x = 18 + Math.random() * Math.max(40, this.width - 36);
    particle.y = randomY
      ? Math.random() * Math.max(0, this.height - 18)
      : -6 - Math.random() * 16;
    particle.phase = Math.random() * Math.PI * 2;
    particle.melting = 0;

    if (layer === 0) {
      particle.spriteIndex = 0;
      particle.size = 3.2 + Math.random() * 2.0;
      particle.vy = 13 + Math.random() * 8;
      particle.vxBase = -3 + Math.random() * 6;
      particle.swayAmp = 5 + Math.random() * 6;
      particle.swayFreq = 0.6 + Math.random() * 0.45;
      particle.baseAlpha = 0.32 + Math.random() * 0.25;
      return;
    }
    if (layer === 1) {
      particle.spriteIndex = Math.random() > 0.5 ? 1 : 2;
      particle.size = 4.6 + Math.random() * 2.6;
      particle.vy = 22 + Math.random() * 12;
      particle.vxBase = -4 + Math.random() * 9;
      particle.swayAmp = 8 + Math.random() * 9;
      particle.swayFreq = 0.75 + Math.random() * 0.55;
      particle.baseAlpha = 0.55 + Math.random() * 0.28;
      return;
    }
    particle.spriteIndex = 3;
    particle.size = 6.8 + Math.random() * 3.0;
    particle.vy = 34 + Math.random() * 14;
    particle.vxBase = -5 + Math.random() * 11;
    particle.swayAmp = 10 + Math.random() * 11;
    particle.swayFreq = 0.9 + Math.random() * 0.55;
    particle.baseAlpha = 0.74 + Math.random() * 0.22;
  }

  private measureAndRenderStatic(): void {
    if (this.destroyed || typeof window === "undefined") {
      return;
    }
    this.dpr = Math.min(window.devicePixelRatio || 1, 1.5);

    const stageRect = this.stage.getBoundingClientRect();
    this.width = Math.max(100, stageRect.width);
    this.height = Math.max(80, stageRect.height);
    this.snowCanvas.width = Math.round(this.width * this.dpr);
    this.snowCanvas.height = Math.round(this.height * this.dpr);
    this.snowContext?.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);

    const formRect = this.form.getBoundingClientRect();
    renderSnowCap(
      this.capCanvas,
      Math.max(1, formRect.width),
      SNOW_CAP_HEIGHT,
      this.dpr,
      this.theme,
    );
  }

  private canAnimate(): boolean {
    return (
      typeof window !== "undefined" &&
      typeof window.requestAnimationFrame === "function"
    );
  }

  private shouldRun(): boolean {
    return (
      !this.destroyed &&
      !this.reducedMotion &&
      this.pageVisible &&
      this.inView &&
      this.snowContext !== null &&
      this.sprites.length === SPRITE_SIZES.length &&
      this.canAnimate()
    );
  }

  private syncLoopState(): void {
    if (this.destroyed) {
      return;
    }
    if (!this.shouldRun()) {
      if (this.rafId !== null) {
        cancelFrame(this.rafId);
        this.rafId = null;
      }
      return;
    }
    if (this.rafId === null) {
      this.lastTimestamp =
        typeof performance === "undefined" ? 0 : performance.now();
      this.rafId = requestFrame(this.tick);
    }
  }

  private tick = (timestamp: number): void => {
    this.rafId = null;
    if (!this.shouldRun()) {
      return;
    }

    if (timestamp - this.lastTimestamp < MIN_FRAME_INTERVAL_MS) {
      this.rafId = requestFrame(this.tick);
      return;
    }

    const delta = Math.min(
      Math.max(0, (timestamp - this.lastTimestamp) / 1000),
      MAX_DELTA_SECONDS,
    );
    this.lastTimestamp = timestamp;
    this.clock += delta;

    const context = this.snowContext;
    if (!context) {
      return;
    }
    const width = this.width;
    const height = this.height;
    const sprites = this.sprites;
    const alphaMultiplier = SNOW_PALETTES[this.theme].flakeAlphaMul;
    const globalWind = Math.sin(this.clock * 0.35) * 4.5;
    const landBase = height - 14;

    context.clearRect(0, 0, width, height);

    for (let index = 0; index < TARGET_COUNT; index += 1) {
      const particle = this.pool[index];

      if (particle.melting > 0) {
        // About 0.35s of a soft shrink-and-fade after touching the ridge.
        particle.melting += delta * 2.8;
        if (particle.melting >= 1) {
          this.resetParticle(particle, false);
          continue;
        }
      } else {
        particle.y += particle.vy * delta;
        const sway =
          Math.sin(this.clock * particle.swayFreq + particle.phase) *
          particle.swayAmp;
        particle.x += (particle.vxBase + globalWind + sway * 0.45) * delta;

        if (particle.x < -12) {
          particle.x = width + 10;
        } else if (particle.x > width + 12) {
          particle.x = -10;
        }

        const inForm = particle.x >= 24 && particle.x <= width - 24;
        const landY = inForm
          ? landBase -
            snowCapHeightAt((particle.x - 24) / Math.max(20, width - 48)) * 0.7
          : height - 4;
        if (particle.y >= landY) {
          particle.y = landY;
          particle.melting = 0.01;
        }
      }

      const topFade = Math.min(1, Math.max(0, (particle.y + 4) / 30));
      const edgeDistance = Math.min(particle.x, width - particle.x);
      const sideFade = Math.min(1, Math.max(0, edgeDistance / 28));
      const meltFade = particle.melting > 0 ? 1 - particle.melting : 1;
      const alpha =
        particle.baseAlpha * alphaMultiplier * topFade * sideFade * meltFade;
      if (alpha <= 0.01) {
        continue;
      }

      const scale = particle.melting > 0 ? 1 - particle.melting * 0.35 : 1;
      const drawSize = particle.size * scale;
      const half = drawSize * 0.5;
      context.globalAlpha = alpha;
      context.drawImage(
        sprites[particle.spriteIndex],
        particle.x - half,
        particle.y - half,
        drawSize,
        drawSize,
      );
    }

    context.globalAlpha = 1;
    this.rafId = requestFrame(this.tick);
  };

  private bindObservers(): void {
    if (typeof document !== "undefined") {
      this.visibilityHandler = () => {
        this.pageVisible = !document.hidden;
        this.syncLoopState();
      };
      document.addEventListener("visibilitychange", this.visibilityHandler);
    }

    if (typeof IntersectionObserver === "function") {
      this.intersectionObserver = new IntersectionObserver(
        (entries) => {
          this.inView = entries[0]?.isIntersecting ?? true;
          this.syncLoopState();
        },
        { threshold: 0.01 },
      );
      this.intersectionObserver.observe(this.form);
    }

    if (typeof ResizeObserver === "function") {
      this.resizeObserver = new ResizeObserver(() => {
        if (this.resizeTimer !== null) {
          clearTimeout(this.resizeTimer);
        }
        this.resizeTimer = setTimeout(() => {
          this.resizeTimer = null;
          this.measureAndRenderStatic();
        }, RESIZE_DEBOUNCE_MS);
      });
      this.resizeObserver.observe(this.form);
    }
  }
}
