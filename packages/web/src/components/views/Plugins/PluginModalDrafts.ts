import { Cell, type SourceCell } from "retend";

import type {
  DesktopMcpCandidate,
  DesktopMcpConnectRequest,
  DesktopMcpConnectValue,
  DesktopMcpTransport,
} from "@/platform/desktopClient";

import { parseMcpLaunchCommand } from "./PluginModalMcpCommand";

export interface ThemeSwatch {
  label: string;
  value: string;
}

export const THEME_SWATCHES: ThemeSwatch[] = [
  { label: "Slate", value: "#64748b" },
  { label: "Indigo", value: "#5e6ad2" },
  { label: "Blue", value: "#3b82f6" },
  { label: "Teal", value: "#14b8a6" },
  { label: "Green", value: "#22c55e" },
  { label: "Amber", value: "#f59e0b" },
  { label: "Rose", value: "#f43f5e" },
  { label: "Violet", value: "#8b5cf6" },
];

export const DEFAULT_PLUGIN_THEME_COLOR = THEME_SWATCHES[0].value;

export interface McpConnectDraft {
  transport: SourceCell<DesktopMcpTransport>;
  url: SourceCell<string>;
  authorize: SourceCell<boolean>;
  oauthClientId: SourceCell<string>;
  oauthClientSecret: SourceCell<string>;
  oauthScopes: SourceCell<string>;
  headers: SourceCell<string>;
  secretHeaders: SourceCell<string>;
  launchCommand: SourceCell<string>;
  env: SourceCell<string>;
  secretEnv: SourceCell<string>;
}

export interface McpReviewDraft {
  name: SourceCell<string>;
  version: SourceCell<string>;
  description: SourceCell<string>;
  themeColor: SourceCell<string>;
  iconSrc: SourceCell<string>;
  seed: (candidate: DesktopMcpCandidate) => void;
}

export interface SecretDraftStore {
  cellFor: (pluginId: string, secretName: string) => SourceCell<string>;
  get: (pluginId: string, secretName: string) => string;
}

export function createMcpConnectDraft(): McpConnectDraft {
  return {
    transport: Cell.source<DesktopMcpTransport>("streamable_http"),
    url: Cell.source(""),
    authorize: Cell.source(false),
    oauthClientId: Cell.source(""),
    oauthClientSecret: Cell.source(""),
    oauthScopes: Cell.source(""),
    headers: Cell.source(""),
    secretHeaders: Cell.source(""),
    launchCommand: Cell.source(""),
    env: Cell.source(""),
    secretEnv: Cell.source(""),
  };
}

export function createMcpReviewDraft(): McpReviewDraft {
  const name = Cell.source("");
  const version = Cell.source("");
  const description = Cell.source("");
  const themeColor = Cell.source(DEFAULT_PLUGIN_THEME_COLOR);
  const iconSrc = Cell.source("");

  return {
    name,
    version,
    description,
    themeColor,
    iconSrc,
    seed(candidate) {
      Cell.batch(() => {
        name.set(candidate.suggestedName);
        version.set(candidate.suggestedVersion ?? "");
        description.set(candidate.suggestedDescription);
        themeColor.set(DEFAULT_PLUGIN_THEME_COLOR);
        iconSrc.set(candidate.suggestedIconSrc ?? "");
      });
    },
  };
}

export function createSecretDraftStore(): SecretDraftStore {
  const values = new Map<string, SourceCell<string>>();
  const keyOf = (pluginId: string, secretName: string) => `${pluginId}.${secretName}`;
  return {
    cellFor(pluginId, secretName) {
      const key = keyOf(pluginId, secretName);
      let cell = values.get(key);
      if (cell === undefined) {
        cell = Cell.source("");
        values.set(key, cell);
      }
      return cell;
    },
    get(pluginId, secretName) {
      return values.get(keyOf(pluginId, secretName))?.get() ?? "";
    },
  };
}

function parseLines(value: string) {
  return value
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

function parseValues(value: string, sensitive: boolean): DesktopMcpConnectValue[] {
  return parseLines(value).map((line, index) => {
    const separator = line.indexOf("=");
    if (separator <= 0) throw new Error(`Line ${index + 1} must use NAME=value.`);
    const name = line.slice(0, separator).trim();
    const itemValue = line.slice(separator + 1).trim();
    if (!name || !itemValue) throw new Error(`Line ${index + 1} must use NAME=value.`);
    return { name, value: itemValue, sensitive };
  });
}

export function buildMcpConnectRequest(draft: McpConnectDraft): DesktopMcpConnectRequest {
  const transport = draft.transport.get();
  if (transport === "stdio") {
    const { command, args } = parseMcpLaunchCommand(draft.launchCommand.get().trim());
    return {
      transport: "stdio",
      command,
      args,
      env: [...parseValues(draft.env.get(), false), ...parseValues(draft.secretEnv.get(), true)],
    };
  }
  return {
    transport: "streamable_http",
    url: draft.url.get().trim(),
    headers: [
      ...parseValues(draft.headers.get(), false),
      ...parseValues(draft.secretHeaders.get(), true),
    ],
    oauth: {
      authorize: draft.authorize.get(),
      clientId: draft.oauthClientId.get().trim(),
      clientSecret: draft.oauthClientSecret.get().trim(),
      scopes: draft.oauthScopes.get().trim().split(/\s+/).filter(Boolean),
    },
  };
}
