import type { McpServers } from "./mcp-settings";
import type { Theme } from "./theme";

export const DEFAULT_SEARCH_URL = "https://api.deepseek.com/v1/tools/search";

export type ProxyMode = "system" | "env" | "direct";

export type ToolPruneMode = "off" | "propose";

export type EconomizerConfig = {
  loopGuard: boolean;
  toolPrune: ToolPruneMode;
  microSkills: boolean;
};

export type AppConfig = {
  baseUrl: string;
  apiKey: string;
  model: string;
  theme: Theme;
  proxyMode: ProxyMode;
  summaryModel: string;
  summaryContextWindow: number | null;
  contextWindow: number;
  searchUrl: string;
  searchApiKey: string;
  allowAllCommands: boolean;
  keepWorktreesOnArchive: boolean;
  programmaticToolCalling: boolean;
  mcpServers: McpServers;
  economizer: EconomizerConfig;
  workspace: string;
};
