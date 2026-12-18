/**
 * Visual definitions of the composer's seasonal snow effect.
 *
 * The visual weight is split between static layers and compositor-only
 * flakes so the workbench never pays per-frame JavaScript cost:
 *
 * - The top-edge snow cap and the four frost corners are drawn once into their
 *   own canvases with a deterministic PRNG, so a resize or a theme change
 *   redraws the same shape instead of a new random one.
 * - The snowfall flakes are plain DOM elements whose fall, drift, sway and
 *   opacity live in CSS keyframes over `transform` and `opacity`. WebKit
 *   composites every flake on the GPU, leaving the main thread free for
 *   spinner and status animations even on a 60Hz display.
 * - The flake descriptors are generated once from a seeded PRNG, so every
 *   render produces the same scene and a theme change only swaps colours.
 */

/** The resolved workbench theme that selects one of the two palettes. */
export type SnowTheme = "dark" | "light";

/** One seasonal colour set; both themes are tuned independently. */
export type SnowPalette = {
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
export const SNOW_PALETTES: Readonly<Record<SnowTheme, SnowPalette>> = {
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

/** Deterministic seed of both static layers and the flake layout. */
const STATIC_SEED = 20261215;

/** Height of the top-edge snow cap layer in CSS pixels. */
export const SNOW_CAP_HEIGHT = 18;

/** Height of the snowfall stage in CSS pixels, matching its fixed class. */
const SNOW_STAGE_HEIGHT = 152;

/** Top entry offset so a flake fades in as it enters the stage. */
const SNOW_START_Y = -16;

/** Gentle default density, matching the reviewed preview. */
export const SNOWFLAKE_COUNT = 28;

/** Deterministic scene layout reused across renders and themes. */
export type SnowflakeSpec = {
  readonly id: number;
  readonly leftPercent: number;
  readonly size: number;
  readonly fallDuration: number;
  readonly fallDelay: number;
  readonly driftX: number;
  readonly swayAmp: number;
  readonly swayDuration: number;
  readonly swayDelay: number;
  readonly baseAlpha: number;
};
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
export function renderSnowCap(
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

/**
 * Builds the deterministic snowfall scene. Each flake carries its depth layer,
 * size, drift, sway and timing in CSS custom properties; compositor keyframes
 * animate only `transform` and `opacity`, so the main thread stays idle.
 */
export function buildSnowflakes(count = SNOWFLAKE_COUNT): SnowflakeSpec[] {
  const random = mulberry32(STATIC_SEED ^ 0x5f3759df);
  const fallDistance = SNOW_STAGE_HEIGHT - 12 - SNOW_START_Y;
  const flakes: SnowflakeSpec[] = [];
  for (let id = 0; id < count; id += 1) {
    // Three depth layers: 42% far, 38% middle, 20% near.
    const roll = random();
    let layer = 1;
    if (roll < 0.42) {
      layer = 0;
    } else if (roll > 0.8) {
      layer = 2;
    }

    let size: number;
    let vy: number;
    let vxBase: number;
    let swayAmp: number;
    let swayFreq: number;
    let baseAlpha: number;
    if (layer === 0) {
      size = 3.2 + random() * 2.0;
      vy = 13 + random() * 8;
      vxBase = -3 + random() * 6;
      swayAmp = 5 + random() * 6;
      swayFreq = 0.6 + random() * 0.45;
      baseAlpha = 0.32 + random() * 0.25;
    } else if (layer === 1) {
      size = 4.6 + random() * 2.6;
      vy = 22 + random() * 12;
      vxBase = -4 + random() * 9;
      swayAmp = 8 + random() * 9;
      swayFreq = 0.75 + random() * 0.55;
      baseAlpha = 0.55 + random() * 0.28;
    } else {
      size = 6.8 + random() * 3.0;
      vy = 34 + random() * 14;
      vxBase = -5 + random() * 11;
      swayAmp = 10 + random() * 11;
      swayFreq = 0.9 + random() * 0.55;
      baseAlpha = 0.74 + random() * 0.22;
    }

    const fallDuration = fallDistance / vy;
    const swayDuration = (Math.PI * 2) / swayFreq;
    const phase = random() * Math.PI * 2;
    flakes.push({
      id,
      leftPercent: 2 + random() * 96,
      size,
      fallDuration,
      fallDelay: -random() * fallDuration,
      driftX: vxBase * fallDuration,
      swayAmp,
      swayDuration,
      swayDelay: -(phase / (Math.PI * 2)) * swayDuration,
      baseAlpha,
    });
  }
  return flakes;
}
