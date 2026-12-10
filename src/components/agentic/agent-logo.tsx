import { type ReactNode, useId } from "react";

/**
 * Inline brand marks for the agent providers a host can offer. Codex, Claude
 * and Antigravity carry their brand colours, the remaining marks keep
 * `currentColor` so they follow the workbench theme, and no mark depends on a
 * remote asset.
 */
type AgentBrand = "codex" | "claude" | "opencode" | "antigravity" | "generic";

const BRAND_NAMES: Record<AgentBrand, string> = {
  codex: "Codex",
  claude: "Claude",
  opencode: "OpenCode",
  antigravity: "Antigravity",
  generic: "Agent",
};

/**
 * Brand of one provider id. OpenAI's Codex line, the native and SDK Claude
 * bridges and OpenCode's prefixed ids share their brand marks, and every other
 * ACP provider falls back to the generic agent mark.
 */
export function agentBrand(providerId: string): AgentBrand {
  const id = providerId.toLowerCase();
  if (id === "codex" || id.startsWith("codex-")) {
    return "codex";
  }
  if (id === "openai" || id.startsWith("openai-")) {
    return "codex";
  }
  if (id === "claude" || id.startsWith("claude-") || id === "claude_sdk") {
    return "claude";
  }
  if (id === "opencode" || id.startsWith("opencode-")) {
    return "opencode";
  }
  if (id === "antigravity" || id.startsWith("antigravity-") || id === "agy") {
    return "antigravity";
  }
  return "generic";
}

const CODEX_PATH =
  "M8.086.457a6.105 6.105 0 013.046-.415c1.333.153 2.521.72 3.564 1.7a.117.117 0 00.107.029c1.408-.346 2.762-.224 4.061.366l.063.03.154.076c1.357.703 2.33 1.77 2.918 3.198.278.679.418 1.388.421 2.126a5.655 5.655 0 01-.18 1.631.167.167 0 00.04.155 5.982 5.982 0 011.578 2.891c.385 1.901-.01 3.615-1.183 5.14l-.182.22a6.063 6.063 0 01-2.934 1.851.162.162 0 00-.108.102c-.255.736-.511 1.364-.987 1.992-1.199 1.582-2.962 2.462-4.948 2.451-1.583-.008-2.986-.587-4.21-1.736a.145.145 0 00-.14-.032c-.518.167-1.04.191-1.604.185a5.924 5.924 0 01-2.595-.622 6.058 6.058 0 01-2.146-1.781c-.203-.269-.404-.522-.551-.821a7.74 7.74 0 01-.495-1.283 6.11 6.11 0 01-.017-3.064.166.166 0 00.008-.074.115.115 0 00-.037-.064 5.958 5.958 0 01-1.38-2.202 5.196 5.196 0 01-.333-1.589 6.915 6.915 0 01.188-2.132c.45-1.484 1.309-2.648 2.577-3.493.282-.188.55-.334.802-.438.286-.12.573-.22.861-.304a.129.129 0 00.087-.087A6.016 6.016 0 015.635 2.31C6.315 1.464 7.132.846 8.086.457zm-.804 7.85a.848.848 0 00-1.473.842l1.694 2.965-1.688 2.848a.849.849 0 001.46.864l1.94-3.272a.849.849 0 00.007-.854l-1.94-3.393zm5.446 6.24a.849.849 0 000 1.695h4.848a.849.849 0 000-1.696h-4.848z";

const CLAUDE_PATH =
  "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";

const OPENCODE_PATH = "M16 6H8v12h8V6zm4 16H4V2h16v20z";

/**
 * Antigravity's arch silhouette, normalised from the official favicon into the
 * shared 24-unit viewBox. The coloured mark reuses the same outline as its mask
 * so the monochrome and coloured forms never drift apart.
 */
const ANTIGRAVITY_PATH =
  "M20.19 20.61C21.31 21.45 22.99 20.89 21.45 19.35C16.83 14.87 17.81 2.55 12.07 2.55C6.33 2.55 7.31 14.87 2.69 19.35C1.01 21.03 2.83 21.45 3.95 20.61C8.29 17.67 8.01 12.49 12.07 12.49C16.13 12.49 15.85 17.67 20.19 20.61Z";

/** Maps the favicon's own coordinate space onto the 24-unit viewBox. */
const ANTIGRAVITY_TRANSFORM =
  "translate(12 12.5) scale(0.235) translate(-55.574 -57.82)";

/**
 * The official mark is a blue silhouette lit by six blurred colour blobs
 * clipped to its own outline. Each entry keeps the favicon's shape and blur
 * radius, and the duplicates that contributed no visible colour were dropped.
 */
const ANTIGRAVITY_BLOBS: ReadonlyArray<{
  blur: number;
  shape: ReactNode;
}> = [
  {
    blur: 18.8078,
    shape: (
      <ellipse
        cx="96.491"
        cy="35.1231"
        rx="29.5007"
        ry="30.1492"
        transform="rotate(76.9243 96.491 35.1231)"
        fill="#FC413D"
      />
    ),
  },
  {
    blur: 15.9884,
    shape: (
      <ellipse
        cx="9.02988"
        cy="41.6647"
        rx="30.832"
        ry="39.9417"
        transform="rotate(74.1257 9.02988 41.6647)"
        fill="#00B95C"
      />
    ),
  },
  {
    blur: 13.7698,
    shape: (
      <ellipse
        cx="33.5661"
        cy="35.4043"
        rx="33.5661"
        ry="35.4043"
        transform="matrix(-0.409539 0.912293 -0.912294 -0.409537 101.25 -15.1674)"
        fill="#FBBC04"
      />
    ),
  },
  {
    blur: 12.297,
    shape: (
      <path
        d="M2.56802 149.695C-15.8116 142.48 15.5987 83.1163 23.4093 63.2203C31.22 43.3244 52.4514 33.0447 70.831 40.26C89.2107 47.4753 110.996 87.2162 103.185 107.112C95.3742 127.008 20.9477 156.91 2.56802 149.695Z"
        fill="#3186FF"
      />
    ),
  },
  {
    blur: 9.29385,
    shape: (
      <ellipse
        cx="92.611"
        cy="23.7962"
        rx="44.2411"
        ry="27.5016"
        transform="rotate(34.0763 92.611 23.7962)"
        fill="#FC413D"
      />
    ),
  },
  {
    blur: 11.5027,
    shape: (
      <ellipse
        cx="23.4949"
        cy="29.5887"
        rx="23.7071"
        ry="13.7869"
        transform="rotate(112.516 23.4949 29.5887)"
        fill="#FFEE48"
      />
    ),
  },
];

/** A four-point spark for any provider without a dedicated brand. */
function GenericMark() {
  return (
    <>
      <path
        d="M12 3c.9 4.4 2.7 6.2 7 7-4.3.8-6.1 2.6-7 7-.9-4.4-2.7-6.2-7-7 4.3-.8 6.1-2.6 7-7Z"
        fill="currentColor"
      />
      <circle cx="19" cy="5" r="1.4" fill="currentColor" />
    </>
  );
}

/** Anthropic's terracotta, also the mark's own fill value. */
const CLAUDE_FILL = "#D97757";

/**
 * Codex's cloud-with-prompt mark, filled by a per-instance blue-violet
 * gradient. The id derives from `useId` sanitized for an SVG fragment
 * reference, so two concurrent marks never share a gradient.
 */
function CodexMark() {
  const gradientId = `codex-gradient-${useId().replace(/[^a-zA-Z0-9_-]/g, "-")}`;
  return (
    <>
      <defs>
        <linearGradient id={gradientId} x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#B1A7FF" />
          <stop offset="50%" stopColor="#7A9DFF" />
          <stop offset="100%" stopColor="#5B6BFF" />
        </linearGradient>
      </defs>
      <path d={CODEX_PATH} fill={`url(#${gradientId})`} />
    </>
  );
}

function AntigravityMark() {
  const key = useId().replace(/[^a-zA-Z0-9_-]/g, "-");
  const maskId = `antigravity-mask-${key}`;
  return (
    <>
      <defs>
        <mask
          id={maskId}
          maskUnits="userSpaceOnUse"
          x="0"
          y="0"
          width="24"
          height="24"
        >
          <path d={ANTIGRAVITY_PATH} fill="#fff" />
        </mask>
        {ANTIGRAVITY_BLOBS.map((blob, index) => (
          <filter
            key={blob.blur}
            id={`antigravity-blur-${key}-${index}`}
            x="-100%"
            y="-100%"
            width="300%"
            height="300%"
          >
            <feGaussianBlur stdDeviation={blob.blur} />
          </filter>
        ))}
      </defs>
      <g mask={`url(#${maskId})`}>
        <g transform={ANTIGRAVITY_TRANSFORM}>
          {ANTIGRAVITY_BLOBS.map((blob, index) => (
            <g
              key={blob.blur}
              filter={`url(#antigravity-blur-${key}-${index})`}
            >
              {blob.shape}
            </g>
          ))}
        </g>
      </g>
    </>
  );
}

const BRAND_PATHS: Record<"opencode", string> = {
  opencode: OPENCODE_PATH,
};

/**
 * Brand mark for one provider. Decorative by default so a row keeps its label
 * as the only announced name; `labeled` turns the mark itself into an image
 * named after the brand, which the model trigger relies on.
 */
export function AgentLogo({
  providerId,
  labeled = false,
  monochrome = false,
  className,
}: {
  providerId: string;
  labeled?: boolean;
  monochrome?: boolean;
  className?: string;
}) {
  const brand = agentBrand(providerId);
  return (
    <svg
      viewBox="0 0 24 24"
      fill="currentColor"
      fillRule="evenodd"
      focusable="false"
      data-agent-logo={brand}
      role={labeled ? "img" : undefined}
      aria-label={labeled ? BRAND_NAMES[brand] : undefined}
      aria-hidden={labeled ? undefined : true}
      className={className}
    >
      {brand === "generic" ? (
        <GenericMark />
      ) : brand === "codex" ? (
        monochrome ? (
          <path d={CODEX_PATH} fill="currentColor" />
        ) : (
          <CodexMark />
        )
      ) : brand === "claude" ? (
        <path
          d={CLAUDE_PATH}
          fill={monochrome ? "currentColor" : CLAUDE_FILL}
        />
      ) : brand === "antigravity" ? (
        monochrome ? (
          <path d={ANTIGRAVITY_PATH} fill="currentColor" />
        ) : (
          <AntigravityMark />
        )
      ) : (
        <path d={BRAND_PATHS.opencode} fill="currentColor" />
      )}
    </svg>
  );
}
