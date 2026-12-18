import { type ReactNode, useId } from "react";

/**
 * Inline brand marks for the agent providers a host can offer. Codex, Claude
 * and Antigravity carry their brand colours, the remaining marks keep
 * `currentColor` so they follow the workbench theme, and no mark depends on a
 * remote asset.
 */
type AgentBrand =
  | "codex"
  | "claude"
  | "opencode"
  | "antigravity"
  | "gemini"
  | "cursor"
  | "qwen"
  | "kimi"
  | "copilot"
  | "sourcegraph"
  | "amp"
  | "cline"
  | "windsurf"
  | "zed"
  | "trae"
  | "generic";

const BRAND_NAMES: Record<AgentBrand, string> = {
  codex: "Codex",
  claude: "Claude",
  opencode: "OpenCode",
  antigravity: "Antigravity",
  gemini: "Gemini",
  cursor: "Cursor",
  qwen: "Qwen",
  kimi: "Kimi",
  copilot: "GitHub Copilot",
  sourcegraph: "Sourcegraph",
  amp: "Amp",
  cline: "Cline",
  windsurf: "Windsurf",
  zed: "Zed",
  trae: "Trae",
  generic: "Agent",
};

function hasPrefix(id: string, prefix: string): boolean {
  return id === prefix || id.startsWith(`${prefix}-`);
}

/**
 * Brand of one provider id. OpenAI's Codex line, the native and SDK Claude
 * bridges, OpenCode's prefixed ids and the common ACP agent brands share their
 * brand marks, and every other ACP provider falls back to the generic agent
 * mark.
 */
export function agentBrand(providerId: string): AgentBrand {
  const id = providerId.toLowerCase();
  if (hasPrefix(id, "codex") || hasPrefix(id, "openai")) {
    return "codex";
  }
  if (
    hasPrefix(id, "claude") ||
    id === "claude_sdk" ||
    id.startsWith("claude_")
  ) {
    return "claude";
  }
  if (hasPrefix(id, "opencode")) {
    return "opencode";
  }
  if (hasPrefix(id, "antigravity") || id === "agy") {
    return "antigravity";
  }
  if (
    hasPrefix(id, "gemini") ||
    hasPrefix(id, "google") ||
    id === "googlegemini"
  ) {
    return "gemini";
  }
  if (hasPrefix(id, "cursor")) {
    return "cursor";
  }
  if (hasPrefix(id, "qwen")) {
    return "qwen";
  }
  if (hasPrefix(id, "kimi") || id.startsWith("moonshot")) {
    return "kimi";
  }
  if (
    hasPrefix(id, "copilot") ||
    hasPrefix(id, "github") ||
    id === "githubcopilot"
  ) {
    return "copilot";
  }
  if (hasPrefix(id, "sourcegraph")) {
    return "sourcegraph";
  }
  if (hasPrefix(id, "amp") || id === "ampcode") {
    return "amp";
  }
  if (hasPrefix(id, "cline")) {
    return "cline";
  }
  if (hasPrefix(id, "windsurf")) {
    return "windsurf";
  }
  if (hasPrefix(id, "zed")) {
    return "zed";
  }
  if (hasPrefix(id, "trae")) {
    return "trae";
  }
  return "generic";
}

const CODEX_PATH =
  "M8.086.457a6.105 6.105 0 013.046-.415c1.333.153 2.521.72 3.564 1.7a.117.117 0 00.107.029c1.408-.346 2.762-.224 4.061.366l.063.03.154.076c1.357.703 2.33 1.77 2.918 3.198.278.679.418 1.388.421 2.126a5.655 5.655 0 01-.18 1.631.167.167 0 00.04.155 5.982 5.982 0 011.578 2.891c.385 1.901-.01 3.615-1.183 5.14l-.182.22a6.063 6.063 0 01-2.934 1.851.162.162 0 00-.108.102c-.255.736-.511 1.364-.987 1.992-1.199 1.582-2.962 2.462-4.948 2.451-1.583-.008-2.986-.587-4.21-1.736a.145.145 0 00-.14-.032c-.518.167-1.04.191-1.604.185a5.924 5.924 0 01-2.595-.622 6.058 6.058 0 01-2.146-1.781c-.203-.269-.404-.522-.551-.821a7.74 7.74 0 01-.495-1.283 6.11 6.11 0 01-.017-3.064.166.166 0 00.008-.074.115.115 0 00-.037-.064 5.958 5.958 0 01-1.38-2.202 5.196 5.196 0 01-.333-1.589 6.915 6.915 0 01.188-2.132c.45-1.484 1.309-2.648 2.577-3.493.282-.188.55-.334.802-.438.286-.12.573-.22.861-.304a.129.129 0 00.087-.087A6.016 6.016 0 015.635 2.31C6.315 1.464 7.132.846 8.086.457zm-.804 7.85a.848.848 0 00-1.473.842l1.694 2.965-1.688 2.848a.849.849 0 001.46.864l1.94-3.272a.849.849 0 00.007-.854l-1.94-3.393zm5.446 6.24a.849.849 0 000 1.695h4.848a.849.849 0 000-1.696h-4.848z";

const CLAUDE_PATH =
  "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";

const OPENCODE_PATH = "M16 6H8v12h8V6zm4 16H4V2h16v20z";

// Remaining marks are normalised Simple Icons paths (24-unit viewBox) and
// follow the workbench theme through `currentColor`.
const GEMINI_PATH =
  "M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81";

const CURSOR_PATH =
  "M11.503.131 1.891 5.678a.84.84 0 0 0-.42.726v11.188c0 .3.162.575.42.724l9.609 5.55a1 1 0 0 0 .998 0l9.61-5.55a.84.84 0 0 0 .42-.724V6.404a.84.84 0 0 0-.42-.726L12.497.131a1.01 1.01 0 0 0-.996 0M2.657 6.338h18.55c.263 0 .43.287.297.515L12.23 22.918c-.062.107-.229.064-.229-.06V12.335a.59.59 0 0 0-.295-.51l-9.11-5.257c-.109-.063-.064-.23.061-.23";

const QWEN_PATH =
  "M23.919 14.545 20.817 9.17l1.47-2.544a.56.56 0 0 0 0-.566l-1.633-2.83a.57.57 0 0 0-.49-.283h-6.207L12.487.402a.57.57 0 0 0-.49-.284H8.732a.56.56 0 0 0-.49.284L5.139 5.775h-2.94a.56.56 0 0 0-.49.284L.077 8.887a.56.56 0 0 0 0 .567L3.18 14.83l-1.47 2.545a.56.56 0 0 0 0 .566l1.634 2.83a.57.57 0 0 0 .49.283h6.205l1.47 2.545a.57.57 0 0 0 .49.284h3.266a.57.57 0 0 0 .49-.284l3.104-5.375h2.94a.57.57 0 0 0 .49-.283l1.634-2.828a.55.55 0 0 0-.004-.568M8.733.686l1.634 2.828-1.634 2.828H21.8L20.164 9.17H7.425L5.63 6.06Zm1.306 19.801-6.205-.002 1.634-2.83h3.265L2.201 6.344h3.267q3.182 5.517 6.367 11.032zm10.124-5.66L18.53 12l-6.532 11.315-1.634-2.83c2.129-3.673 4.25-7.351 6.373-11.028h3.592l3.102 5.374z";

const KIMI_PATH =
  "M21.765.351C22.998.351 24 1.353 24 2.586S22.998 4.82 21.765 4.82h-1.974c-.15 0-.26-.12-.26-.26V2.586A2.237 2.237 0 0 1 21.765.35M9.41 13.388l8.447-8.377c.16-.16.07-.471-.14-.471h-4.55s-.1.02-.14.06l-9.099 9.029c-.14.14-.35.02-.35-.21V4.81c0-.15-.1-.27-.221-.27H.22c-.12 0-.22.12-.22.27v18.57c0 .15.1.27.22.27h3.137c.12 0 .22-.12.22-.27v-3.79c0-.08.03-.16.08-.21l2.826-2.796c.07-.07.16-.08.241-.03l7.546 5.551a8.9 8.9 0 0 0 4.018 1.493c.12.01.23-.11.23-.27V19.76c0-.14-.08-.25-.19-.26a5.8 5.8 0 0 1-2.355-.942l-6.533-4.73c-.14-.09-.15-.32-.03-.441";

const COPILOT_PATH =
  "M23.922 16.997C23.061 18.492 18.063 22.02 12 22.02 5.937 22.02.939 18.492.078 16.997A.641.641 0 0 1 0 16.741v-2.869a.883.883 0 0 1 .053-.22c.372-.935 1.347-2.292 2.605-2.656.167-.429.414-1.055.644-1.517a10.098 10.098 0 0 1-.052-1.086c0-1.331.282-2.499 1.132-3.368.397-.406.89-.717 1.474-.952C7.255 2.937 9.248 1.98 11.978 1.98c2.731 0 4.767.957 6.166 2.093.584.235 1.077.546 1.474.952.85.869 1.132 2.037 1.132 3.368 0 .368-.014.733-.052 1.086.23.462.477 1.088.644 1.517 1.258.364 2.233 1.721 2.605 2.656a.841.841 0 0 1 .053.22v2.869a.641.641 0 0 1-.078.256Zm-11.75-5.992h-.344a4.359 4.359 0 0 1-.355.508c-.77.947-1.918 1.492-3.508 1.492-1.725 0-2.989-.359-3.782-1.259a2.137 2.137 0 0 1-.085-.104L4 11.746v6.585c1.435.779 4.514 2.179 8 2.179 3.486 0 6.565-1.4 8-2.179v-6.585l-.098-.104s-.033.045-.085.104c-.793.9-2.057 1.259-3.782 1.259-1.59 0-2.738-.545-3.508-1.492a4.359 4.359 0 0 1-.355-.508Zm2.328 3.25c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm-5 0c.549 0 1 .451 1 1v2c0 .549-.451 1-1 1-.549 0-1-.451-1-1v-2c0-.549.451-1 1-1Zm3.313-6.185c.136 1.057.403 1.913.878 2.497.442.544 1.134.938 2.344.938 1.573 0 2.292-.337 2.657-.751.384-.435.558-1.15.558-2.361 0-1.14-.243-1.847-.705-2.319-.477-.488-1.319-.862-2.824-1.025-1.487-.161-2.192.138-2.533.529-.269.307-.437.808-.438 1.578v.021c0 .265.021.562.063.893Zm-1.626 0c.042-.331.063-.628.063-.894v-.02c-.001-.77-.169-1.271-.438-1.578-.341-.391-1.046-.69-2.533-.529-1.505.163-2.347.537-2.824 1.025-.462.472-.705 1.179-.705 2.319 0 1.211.175 1.926.558 2.361.365.414 1.084.751 2.657.751 1.21 0 1.902-.394 2.344-.938.475-.584.742-1.44.878-2.497Z";

const SOURCEGRAPH_PATH =
  "M17.897 3.84a2.38 2.38 0 1 1 3.09 3.623l-3.525 3.006-2.59-.919-.967-.342-1.625-.576 1.312-1.12.78-.665 3.525-3.007zm-8.27 13.313.78-.665 1.312-1.12-1.624-.575-.967-.344-2.59-.918-3.525 3.007a2.38 2.38 0 1 0 3.09 3.622l3.525-3.007zM8.724 7.37l2.592.92 2.09-1.784-.84-4.556a2.38 2.38 0 1 0-4.683.865l.841 4.555zm6.554 9.262-2.592-.92-2.091 1.784.842 4.557a2.38 2.38 0 0 0 4.682-.866l-.841-4.555zm8.186-.564a2.38 2.38 0 0 0-1.449-3.04l-4.365-1.55-.967-.342-1.625-.576-.966-.343-2.59-.92-.967-.342-1.624-.576-.967-.343-4.366-1.55a2.38 2.38 0 1 0-1.591 4.488l4.366 1.55.966.342 1.625.576.965.343 2.591.92.967.342 1.624.577.966.342 4.367 1.55a2.38 2.38 0 0 0 3.04-1.447";

const AMP_PATH =
  "M12 0c6.628 0 12 5.373 12 12s-5.372 12-12 12C5.373 24 0 18.627 0 12S5.373 0 12 0zm-.92 19.278l5.034-8.377a.444.444 0 00.097-.268.455.455 0 00-.455-.455l-2.851.004.924-5.468-.927-.003-5.018 8.367s-.1.183-.1.291c0 .251.204.455.455.455l2.831-.004-.901 5.458z";

const CLINE_PATH =
  "m23.365 13.556-1.442-2.895V8.994c0-2.764-2.218-5.002-4.954-5.002h-2.464c.178-.367.276-.779.276-1.213A2.77 2.77 0 0 0 12.018 0a2.77 2.77 0 0 0-2.763 2.779c0 .434.098.846.276 1.213H7.067c-2.736 0-4.954 2.238-4.954 5.002v1.667L.64 13.549c-.149.29-.149.636 0 .927l1.472 2.855v1.667C2.113 21.762 4.33 24 7.067 24h9.902c2.736 0 4.954-2.238 4.954-5.002V17.33l1.44-2.865c.143-.286.143-.622.002-.91m-12.854 2.36a2.27 2.27 0 0 1-2.261 2.273 2.27 2.27 0 0 1-2.261-2.273v-4.042A2.27 2.27 0 0 1 8.249 9.6a2.267 2.267 0 0 1 2.262 2.274zm7.285 0a2.27 2.27 0 0 1-2.26 2.273 2.27 2.27 0 0 1-2.262-2.273v-4.042A2.267 2.267 0 0 1 15.535 9.6a2.267 2.267 0 0 1 2.261 2.274z";

const WINDSURF_PATH =
  "M23.55 5.067c-1.2038-.002-2.1806.973-2.1806 2.1765v4.8676c0 .972-.8035 1.7594-1.7597 1.7594-.568 0-1.1352-.286-1.4718-.7659l-4.9713-7.1003c-.4125-.5896-1.0837-.941-1.8103-.941-1.1334 0-2.1533.9635-2.1533 2.153v4.8957c0 .972-.7969 1.7594-1.7596 1.7594-.57 0-1.1363-.286-1.4728-.7658L.4076 5.1598C.2822 4.9798 0 5.0688 0 5.2882v4.2452c0 .2147.0656.4228.1884.599l5.4748 7.8183c.3234.462.8006.8052 1.3509.9298 1.3771.313 2.6446-.747 2.6446-2.0977v-4.893c0-.972.7875-1.7593 1.7596-1.7593h.003a1.798 1.798 0 0 1 1.4718.7658l4.9723 7.0994c.4135.5905 1.05.941 1.8093.941 1.1587 0 2.1515-.9645 2.1515-2.153v-4.8948c0-.972.7875-1.7594 1.7596-1.7594h.194a.22.22 0 0 0 .2204-.2202v-4.622a.22.22 0 0 0-.2203-.2203Z";

const ZED_PATH =
  "M2.25 1.5a.75.75 0 0 0-.75.75v16.5H0V2.25A2.25 2.25 0 0 1 2.25 0h20.095c1.002 0 1.504 1.212.795 1.92L10.764 14.298h3.486V12.75h1.5v1.922a1.125 1.125 0 0 1-1.125 1.125H9.264l-2.578 2.578h11.689V9h1.5v9.375a1.5 1.5 0 0 1-1.5 1.5H5.185L2.562 22.5H21.75a.75.75 0 0 0 .75-.75V5.25H24v16.5A2.25 2.25 0 0 1 21.75 24H1.655C.653 24 .151 22.788.86 22.08L13.19 9.75H9.75v1.5h-1.5V9.375A1.125 1.125 0 0 1 9.375 8.25h5.314l2.625-2.625H5.625V15h-1.5V5.625a1.5 1.5 0 0 1 1.5-1.5h13.19L21.438 1.5z";

const TRAE_PATH =
  "M24 20.5H3.5V17H0V3.5h24ZM3.5 17h17V7h-17Zm8.5-5-2.5 2.5L7 12l2.5-2.5Zm7 0-2.5 2.5L14 12l2.5-2.5z";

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

const BRAND_PATHS: Record<
  | "opencode"
  | "gemini"
  | "cursor"
  | "qwen"
  | "kimi"
  | "copilot"
  | "sourcegraph"
  | "amp"
  | "cline"
  | "windsurf"
  | "zed"
  | "trae",
  string
> = {
  opencode: OPENCODE_PATH,
  gemini: GEMINI_PATH,
  cursor: CURSOR_PATH,
  qwen: QWEN_PATH,
  kimi: KIMI_PATH,
  copilot: COPILOT_PATH,
  sourcegraph: SOURCEGRAPH_PATH,
  amp: AMP_PATH,
  cline: CLINE_PATH,
  windsurf: WINDSURF_PATH,
  zed: ZED_PATH,
  trae: TRAE_PATH,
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
        <path d={BRAND_PATHS[brand]} fill="currentColor" />
      )}
    </svg>
  );
}
