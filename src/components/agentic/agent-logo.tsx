/**
 * Inline brand marks for the agent providers a host can offer. Every mark is
 * vector art drawn in `currentColor`, so it follows the workbench theme and
 * never depends on a remote asset or a new dependency.
 */
type AgentBrand = "codex" | "claude" | "opencode" | "generic";

const BRAND_NAMES: Record<AgentBrand, string> = {
  codex: "Codex",
  claude: "Claude",
  opencode: "OpenCode",
  generic: "Agent",
};

/**
 * Brand of one provider id. OpenAI's Codex line shares the knot mark, the
 * native and SDK Claude bridges share the starburst, and every other ACP
 * provider falls back to the generic agent mark.
 */
export function agentBrand(providerId: string): AgentBrand {
  switch (providerId) {
    case "codex":
    case "openai":
      return "codex";
    case "claude":
    case "claude_sdk":
      return "claude";
    case "opencode":
      return "opencode";
    default:
      return "generic";
  }
}

/** Three interlocking petals read as the Codex knot at small sizes. */
function CodexMark() {
  return (
    <>
      {[0, 60, 120].map((angle) => (
        <ellipse
          key={angle}
          cx="12"
          cy="12"
          rx="4"
          ry="9"
          transform={`rotate(${angle} 12 12)`}
        />
      ))}
    </>
  );
}

/** The Claude starburst: twelve tapered rays of alternating reach. */
function ClaudeMark() {
  return (
    <>
      {Array.from({ length: 12 }, (_, index) => {
        const angle = (index * Math.PI) / 6;
        const outer = index % 3 === 0 ? 10 : 8;
        const inner = index % 3 === 0 ? 2.4 : 3.4;
        return (
          <line
            key={index}
            x1={12 + Math.cos(angle) * inner}
            y1={12 + Math.sin(angle) * inner}
            x2={12 + Math.cos(angle) * outer}
            y2={12 + Math.sin(angle) * outer}
          />
        );
      })}
    </>
  );
}

/** A terminal prompt inside a rounded tile, the OpenCode code mark. */
function OpenCodeMark() {
  return (
    <>
      <rect x="3" y="3" width="18" height="18" rx="4" />
      <path d="M8 9.5 11 12l-3 2.5" />
      <path d="M13 15h3" />
    </>
  );
}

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

/**
 * Brand mark for one provider. Decorative by default so a row keeps its label
 * as the only announced name; `labeled` turns the mark itself into an image
 * named after the brand, which the model trigger relies on.
 */
export function AgentLogo({
  providerId,
  labeled = false,
  className,
}: {
  providerId: string;
  labeled?: boolean;
  className?: string;
}) {
  const brand = agentBrand(providerId);
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.6}
      strokeLinecap="round"
      strokeLinejoin="round"
      focusable="false"
      data-agent-logo={brand}
      role={labeled ? "img" : undefined}
      aria-label={labeled ? BRAND_NAMES[brand] : undefined}
      aria-hidden={labeled ? undefined : true}
      className={className}
    >
      {brand === "codex" ? <CodexMark /> : null}
      {brand === "claude" ? <ClaudeMark /> : null}
      {brand === "opencode" ? <OpenCodeMark /> : null}
      {brand === "generic" ? <GenericMark /> : null}
    </svg>
  );
}
