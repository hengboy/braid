import {
  Bell,
  Blocks,
  Bot,
  Code,
  Cpu,
  Database,
  FileText,
  Folder,
  GitBranch,
  Globe,
  Key,
  Layers,
  LayoutGrid,
  type LucideIcon,
  MessageSquare,
  Notebook,
  Search,
  Shield,
  Sliders,
  Sparkles,
  Terminal,
  Users,
  Workflow,
  Wrench,
  Zap,
} from "lucide-react";

/**
 * Ordered controlled icon tokens a `contributes.settingsSections` entry may
 * name. Plugins never supply SVG, URLs or file paths: the host resolves one of
 * these fixed tokens against the bundled lucide icon set.
 */
export const PLUGIN_ICON_TOKENS = [
  "blocks",
  "users",
  "sparkles",
  "notebook",
  "wrench",
  "terminal",
  "bot",
  "git-branch",
  "database",
  "globe",
  "shield",
  "bell",
  "code",
  "file-text",
  "folder",
  "layers",
  "layout-grid",
  "message-square",
  "search",
  "sliders",
  "zap",
  "cpu",
  "key",
  "workflow",
] as const;

export type PluginIconToken = (typeof PLUGIN_ICON_TOKENS)[number];

/** Strict whitelist mapping every controlled icon token to one lucide icon. */
export const PLUGIN_ICON_MAP: Record<PluginIconToken, LucideIcon> = {
  blocks: Blocks,
  users: Users,
  sparkles: Sparkles,
  notebook: Notebook,
  wrench: Wrench,
  terminal: Terminal,
  bot: Bot,
  "git-branch": GitBranch,
  database: Database,
  globe: Globe,
  shield: Shield,
  bell: Bell,
  code: Code,
  "file-text": FileText,
  folder: Folder,
  layers: Layers,
  "layout-grid": LayoutGrid,
  "message-square": MessageSquare,
  search: Search,
  sliders: Sliders,
  zap: Zap,
  cpu: Cpu,
  key: Key,
  workflow: Workflow,
};

/**
 * Resolves one settings-section icon token. Missing, unknown or non-whitelisted
 * values fall back to `Blocks` so a manifest can never inject arbitrary markup.
 */
export function getPluginSectionIcon(token?: string | null): LucideIcon {
  if (!token || !Object.hasOwn(PLUGIN_ICON_MAP, token)) {
    return Blocks;
  }
  return PLUGIN_ICON_MAP[token as PluginIconToken] ?? Blocks;
}
