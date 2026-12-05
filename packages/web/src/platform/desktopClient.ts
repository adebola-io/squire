import * as v from "valibot";

import { delay } from "@/utils/misc";

import type {
  ConversationMessage,
  ConversationMode,
  ConversationRun,
  DesktopConversation,
  EventSourcesResponse,
  ModelRef,
  RoutineListResponse,
  RoutineRecord,
  RoutineTab,
  TriggerInput,
} from "./desktopEvents";
import {
  ConversationListResponseSchema,
  ConversationRunsResponseSchema,
  ConversationSnapshotSchema,
  EventSourcesResponseSchema,
  MessagePageSchema,
  RoutineListResponseSchema,
  RoutineRecordSchema,
} from "./desktopEvents";
import { devicePath, type DeviceId } from "./deviceScope";
import type { ExternalPopupHandle } from "./host";

/** Set by the relay's proxy on its own refusals, so an unreachable computer is told apart from a
 * computer that answered with an error of its own.
 */
const PROXY_REFUSED_HEADER = "x-squire-proxy-refused";

export class DesktopRequestError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code?: string,
    /** True when the request never reached `device`: the proxy refused it. */
    readonly unreachable = false,
    readonly fields?: Record<string, string>,
  ) {
    super(message);
    this.name = "DesktopRequestError";
  }
}

async function desktopResponse<T>(response: Response): Promise<T> {
  if (!response.ok) {
    const unreachable = response.headers.get(PROXY_REFUSED_HEADER) === "1";
    const body = await response.text();
    let message: string | undefined;
    let code: string | undefined;
    let fields: Record<string, string> | undefined;
    try {
      const parsed: unknown = JSON.parse(body);
      if (parsed && typeof parsed === "object") {
        const record = parsed as Record<string, unknown>;
        if (typeof record.code === "string" && typeof record.message === "string") {
          code = record.code;
          message = record.message;
          if (record.fields && typeof record.fields === "object") {
            fields = Object.fromEntries(
              Object.entries(record.fields).filter(
                (entry): entry is [string, string] => typeof entry[1] === "string",
              ),
            );
          }
        } else if (typeof record.error === "string") {
          message = record.error;
        }
      }
    } catch {
      // Other desktop endpoints retain their existing text/error response.
    }
    throw new DesktopRequestError(
      message ?? (body || `Request failed with status ${response.status}`),
      response.status,
      code,
      unreachable,
      fields,
    );
  }
  return response.json();
}

const jsonInit = (body: unknown = {}, method = "POST"): RequestInit => ({
  method,
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify(body),
});

/** One request to `device`. Its failures carry whether the computer could be reached at all. */
export async function desktopRequest<T>(
  device: DeviceId,
  path: string,
  init?: RequestInit,
): Promise<T> {
  return desktopResponse<T>(await fetch(devicePath(device, path), init));
}

export const desktopGet = <T>(device: DeviceId, path: string, signal?: AbortSignal) =>
  desktopRequest<T>(device, path, { signal });
export const desktopPost = <T>(device: DeviceId, path: string, body?: unknown) =>
  desktopRequest<T>(device, path, jsonInit(body));
const desktopPostForm = <T>(device: DeviceId, path: string, body: FormData) =>
  desktopRequest<T>(device, path, { method: "POST", body });
const bulkDelete = (device: DeviceId, path: string) =>
  desktopPost<BulkDeleteResult>(device, path, { confirmation: "DELETE" });

/** Local-only routes on this computer, never through a proxy. */
export const localGet = <T>(path: string, signal?: AbortSignal) =>
  fetch(path, { signal }).then((res) => desktopResponse<T>(res));
export const localPost = <T>(path: string, body?: unknown) =>
  fetch(path, jsonInit(body)).then((res) => desktopResponse<T>(res));

interface OnboardingStatus {
  pending: boolean;
}
export const getOnboardingStatus = () => localGet<OnboardingStatus>("/desktop/onboarding");
export const completeOnboarding = () => localPost<OnboardingStatus>("/desktop/onboarding");

interface DesktopSettingsPorts {
  web: number;
}
interface DesktopSettingsLimits {
  connectionPayloadRetentionDays: number;
  maxFileSizeBytes: number;
  maxReadFileSizeBytes: number;
  maxSearchLineLength: number;
  commandTimeoutMs: number;
  actionMaxRuntimeMs: number;
  commandOutputLimitBytes: number;
  treeMaxResults: number;
}

/** Persisted settings. */
export interface DesktopSettingsValues {
  ports: DesktopSettingsPorts;
  limits: DesktopSettingsLimits;
}

export interface DesktopSettingsResponse {
  settings: DesktopSettingsValues;
  restartRequired: boolean;
}

export const getDesktopSettings = (device: DeviceId) =>
  desktopGet<DesktopSettingsResponse>(device, "/desktop/settings");
type DesktopSettingsChange = {
  [Key in keyof DesktopSettingsValues]?: DesktopSettingsValues[Key] extends object
    ? Partial<DesktopSettingsValues[Key]>
    : DesktopSettingsValues[Key];
};

export const updateDesktopSettings = (device: DeviceId, change: DesktopSettingsChange) =>
  desktopPost<DesktopSettingsResponse>(device, "/desktop/settings", change);

export type PersonalizationPreset = "default" | "warm" | "friendly" | "concise";

export interface DesktopPersonalization {
  preset: PersonalizationPreset;
  instructions: string;
}

export const getDesktopPersonalization = (device: DeviceId, signal?: AbortSignal) =>
  desktopGet<DesktopPersonalization>(device, "/desktop/personalization", signal);

export const updateDesktopPersonalization = (device: DeviceId, value: DesktopPersonalization) =>
  desktopRequest<DesktopPersonalization>(
    device,
    "/desktop/personalization",
    jsonInit(value, "PUT"),
  );

export interface BulkDeleteResult {
  deleted: number;
}

export interface DesktopPluginIndex {
  plugins: DesktopPlugin[];
}

/** Manifest environment/header value: a literal or plugin-secret reference. */
export type DesktopMcpConfigValue = string | { secret: string };

export type DesktopMcpConfig<V = Record<string, DesktopMcpConfigValue>> =
  | { transport: "stdio"; command: string; args?: string[]; env?: V }
  | { transport: "streamable_http"; url: string; headers?: V };

export type DesktopMcpTransport = DesktopMcpConfig["transport"];

export type DesktopPluginConnectionKind = "oauth" | "pairing";

export interface DesktopPlugin {
  id: string;
  name: string;
  version: string | null;
  description: string;
  themeColor: string;
  runtime: "wasm" | "mcp";
  /** Only present for plugins installed through the curated marketplace. */
  marketplace?: DesktopMarketplaceProvenance;
  /** Whether this HTTP MCP server supports OAuth authorization. */
  oauth: boolean;
  /** Connection type declared by a WASM plugin (`oauth` or `pairing`). */
  connection?: DesktopPluginConnectionKind;
  enabled: boolean;
  secrets: DesktopPluginSecret[];
  actions: DesktopPluginAction[];
  /** Events published by this plugin; omitted by older remote hosts. */
  events?: DesktopPluginEvent[];
}

export interface DesktopPluginEventFilter {
  name: string;
  label: string;
}

export interface DesktopPluginEvent {
  id: string;
  name: string;
  description: string;
  delivery: "push" | "poll" | null;
  filters: DesktopPluginEventFilter[];
}

export interface DesktopPluginSecret {
  name: string;
  description: string;
}

export interface DesktopPluginSecretState extends DesktopPluginSecret {
  configured: boolean;
}

export interface DesktopPluginSecretsResponse {
  secrets: DesktopPluginSecretState[];
}

export interface DesktopPluginAction {
  id: string;
  name: string;
  description: string;
  args: string[];
  mutative: boolean;
  enabled: boolean;
}

export interface DesktopPluginPreviewIcons {
  light: string;
  dark: string;
}

export interface DesktopPluginPreviewResult {
  fileName: string;
  status: "previewed" | "error";
  error?: string;
  iconDataUrls?: DesktopPluginPreviewIcons;
  plugin?: DesktopPluginPreview;
}

/** Common fields in uploaded plugin manifests. */
interface DesktopPluginPreviewBase {
  id: string;
  name: string;
  version?: string;
  description: string;
  themeColor: string;
  secrets: DesktopPluginSecret[];
}

export type DesktopPluginPreview =
  | (DesktopPluginPreviewBase & { runtime: "wasm"; actions: DesktopPluginPreviewAction[] })
  | (DesktopPluginPreviewBase & { runtime: "mcp"; mcp: DesktopMcpConfig });

export interface DesktopPluginPreviewAction {
  name: string;
  description: string;
}

export interface DesktopPluginImportResponse {
  results: DesktopPluginImportResult[];
}

export interface DesktopPluginImportResult {
  fileName: string;
  status: "installed" | "error";
  error?: string;
  plugin?: DesktopPlugin;
}

export interface DesktopMcpConnectValue {
  name: string;
  value: string;
  sensitive?: boolean;
}

export type DesktopMcpConnectRequest = DesktopMcpConfig<DesktopMcpConnectValue[]> & {
  oauth?: {
    authorize: boolean;
    clientId: string;
    clientSecret: string;
    scopes: string[];
  };
};

export interface DesktopMcpCandidateAction {
  name: string;
  upstreamName: string;
  title?: string | null;
  description: string;
}

export interface DesktopMcpCandidate {
  candidateId: string;
  suggestedName: string;
  suggestedDescription: string;
  suggestedVersion?: string | null;
  suggestedIconSrc?: string | null;
  websiteUrl?: string | null;
  connection: string;
  protocolVersion?: string | null;
  actions: DesktopMcpCandidateAction[];
  secrets: DesktopPluginSecret[];
}

export interface DesktopMcpAuthorization {
  candidateId: string;
  authorizationUrl: string;
}

export type DesktopMcpConnectResponse =
  | { status: "ready"; candidate: DesktopMcpCandidate }
  | ({ status: "oauth_required" } & DesktopMcpAuthorization);

export type DesktopMcpCandidateStatus =
  | { status: "pending" }
  | { status: "ready"; candidate: DesktopMcpCandidate }
  | { status: "authorized" }
  | { status: "failed"; error: string };

export interface DesktopMcpInstallRequest {
  name: string;
  version?: string | null;
  description: string;
  themeColor: string;
  iconSrc?: string | null;
}

/** Secret values for each upload, keyed by filename. */
export type DesktopPluginCredentials = Record<string, Record<string, string>>;

function pluginFilesFormData(files: File[], credentials: DesktopPluginCredentials = {}) {
  const formData = new FormData();
  for (const file of files) {
    formData.append("plugins", file, file.name);
  }
  if (Object.keys(credentials).length) {
    formData.append("credentials", JSON.stringify(credentials));
  }
  return formData;
}

export interface DesktopDirectoryEntry {
  name: string;
  path: string;
}

export interface DesktopDriveEntry extends DesktopDirectoryEntry {
  /** The drive the listed folder is on. */
  current: boolean;
}

export interface DesktopDirectoryListing {
  path: string;
  parentPath: string | null;
  homePath: string;
  /** Every folder from the filesystem root down to `path`. */
  breadcrumbs: DesktopDirectoryEntry[];
  /** Drive roots on Windows; empty on other systems. */
  drives: DesktopDriveEntry[];
  directories: DesktopDirectoryEntry[];
}

export const listWorkspaceRoots = <T>(device: DeviceId) =>
  desktopGet<T>(device, "/desktop/workspaces");
export const browseWorkspaceDirectories = (
  device: DeviceId,
  path?: string,
  signal?: AbortSignal,
) => {
  const query = path === undefined ? "" : `?path=${encodeURIComponent(path)}`;
  return desktopGet<DesktopDirectoryListing>(device, `/desktop/workspaces/browse${query}`, signal);
};
export const addWorkspaceRoot = (device: DeviceId, path: string) =>
  desktopPost(device, "/desktop/workspaces/add", { path });
export const setWorkspaceRootEnabled = (device: DeviceId, path: string) =>
  desktopPost(device, "/desktop/workspaces/toggle", { path });
export const removeWorkspaceRoot = (device: DeviceId, path: string) =>
  desktopPost(device, "/desktop/workspaces/remove", { path });
export const revealWorkspaceRoot = (device: DeviceId, path: string) =>
  desktopPost(device, "/desktop/workspaces/reveal", { path });

export interface OpenLocalPathResult {
  /**
   * `revealed` means the path was shown instead of opened because opening it could execute
   * code.
   */
  action: "opened" | "revealed";
  path: string;
}

/** Open an enabled-root file or folder using the system default application. */
export const openLocalPath = (device: DeviceId, path: string) =>
  desktopPost<OpenLocalPathResult>(device, "/desktop/files/open", { path });

/** Encode a nonempty search query. */
const searchParam = (query: string, separator: "?" | "&") =>
  query === "" ? "" : `${separator}q=${encodeURIComponent(query)}`;

interface ConnectionCursor {
  lastActivityAt: string;
  cursorId: string;
}

export const listAllConnectionThreads = <T>(
  device: DeviceId,
  limit: number,
  before: ConnectionCursor | null,
  query: string,
  signal?: AbortSignal,
) => {
  const cursor =
    before === null
      ? ""
      : `&beforeLastActivityAt=${encodeURIComponent(before.lastActivityAt)}&beforeId=${encodeURIComponent(before.cursorId)}`;
  return desktopGet<T>(
    device,
    `/desktop/connections/threads?limit=${limit}${cursor}${searchParam(query, "&")}`,
    signal,
  );
};
export const getConnectionThread = <T>(device: DeviceId, threadId: string, signal?: AbortSignal) =>
  desktopGet<T>(device, `/desktop/threads/${encodeURIComponent(threadId)}`, signal);
export const deleteConnectionThread = (device: DeviceId, threadId: string) =>
  desktopPost<boolean>(device, `/desktop/threads/${encodeURIComponent(threadId)}/delete`);
export const listActivityForThread = <T>(
  device: DeviceId,
  threadId: string,
  limit: number,
  before: string | null,
  signal?: AbortSignal,
) =>
  desktopGet<T>(
    device,
    `/desktop/threads/${threadId}/calls?limit=${limit}${before === null ? "" : `&before=${encodeURIComponent(before)}`}`,
    signal,
  );
export const getThreadCall = <T>(device: DeviceId, entryId: string, signal?: AbortSignal) =>
  desktopGet<T>(device, `/desktop/thread-calls/${encodeURIComponent(entryId)}`, signal);

const pluginPath = (pluginId: string, suffix = "") =>
  `/desktop/plugins/${encodeURIComponent(pluginId)}${suffix}`;

export const listInstalledPlugins = (device: DeviceId) =>
  desktopGet<DesktopPluginIndex>(device, "/desktop/plugins");

/** Public discovery is separate from installed plugin state and never used as an install instruction. */
export interface DesktopMarketplaceProvenance {
  integrationId: string;
  artifactSha256?: string;
}

export interface DesktopMarketplaceManifest {
  id: string;
  name: string;
  description: string;
  version: string | null;
  runtime: "wasm" | "mcp";
  /** Connection type declared by a WASM plugin (`oauth` or `pairing`). */
  connection?: DesktopPluginConnectionKind;
  mcpTransport?: "stdio" | "streamable_http" | "loopback_http";
  secrets: DesktopPluginSecret[];
  events?: DesktopPluginEvent[];
  themeColor: string;
}

export interface DesktopMarketplaceCategory {
  id: string;
  name: string;
}

/** A Discover filter. Entries name its categories, never the group itself. */
export interface DesktopMarketplaceCategoryGroup {
  id: string;
  name: string;
  categories: DesktopMarketplaceCategory[];
}

export interface DesktopMarketplaceUpdate {
  /** Patch releases install themselves; higher minors wait for approval. */
  kind: "auto" | "approval";
  version: string;
}

export interface DesktopMarketplaceEntry {
  artifactSha256: string | null;
  manifest: DesktopMarketplaceManifest;
  categories: string[];
  experimental: boolean;
  overview?: string;
  releaseNotes?: string;
  publishedAt?: string;
  installation: "not_installed" | "managed" | "unmanaged";
  /** Present when the installed copy is older than the published one. */
  update?: DesktopMarketplaceUpdate | null;
  iconUrl: string;
}

export interface DesktopMarketplaceCatalog {
  groups: DesktopMarketplaceCategoryGroup[];
  entries: DesktopMarketplaceEntry[];
}

export interface DesktopMarketplaceSnapshot {
  catalog: DesktopMarketplaceCatalog | null;
  error?: string;
}

export const getCachedMarketplace = (device: DeviceId) =>
  desktopGet<DesktopMarketplaceSnapshot>(device, "/desktop/plugins/marketplace");

export const refreshMarketplace = (device: DeviceId) =>
  desktopPost<DesktopMarketplaceSnapshot>(device, "/desktop/plugins/marketplace/refresh");

/** Backend-owned install/update operation; remains active across view changes. */
export interface DesktopMarketplaceOperation {
  id: string;
  integrationId: string;
  status: "queued" | "running" | "cancelling" | "succeeded" | "failed" | "cancelled";
  phase: string;
  percent: number | null;
  error: string | null;
  createdAt: number;
  finishedAt: number | null;
}

const marketplaceOperationsPath = "/desktop/plugins/marketplace/operations";
export const listMarketplaceOperations = (device: DeviceId) =>
  desktopGet<DesktopMarketplaceOperation[]>(device, marketplaceOperationsPath);
export const cancelMarketplaceOperation = (device: DeviceId, id: string) =>
  desktopPost<DesktopMarketplaceOperation>(
    device,
    `${marketplaceOperationsPath}/${encodeURIComponent(id)}/cancel`,
  );

const MARKETPLACE_OPERATION_TIMEOUT_MS = 5 * 60 * 1000;

/**
 * Polls an install or update until it settles. Installation runs in the background, so a
 * caller that needs the Plugin in place (hosted authorization, say) has to wait for it.
 */
export async function waitForMarketplaceOperation(device: DeviceId, operationId: string) {
  const deadline = Date.now() + MARKETPLACE_OPERATION_TIMEOUT_MS;
  for (;;) {
    const operations = await listMarketplaceOperations(device);
    const operation = operations.find((candidate) => candidate.id === operationId);
    if (!operation) throw new Error("Marketplace operation not found.");
    if (["succeeded", "failed", "cancelled"].includes(operation.status)) return operation;
    if (Date.now() > deadline) throw new Error("Marketplace operation timed out.");
    await new Promise((resolve) => setTimeout(resolve, 750));
  }
}
function marketplaceRelease(entry: DesktopMarketplaceEntry) {
  const { id, version } = entry.manifest;
  if (!version || !entry.artifactSha256) throw new Error("Marketplace release is unavailable.");
  return { id, version, artifactSha256: entry.artifactSha256 };
}

export const installMarketplaceWasm = (device: DeviceId, entry: DesktopMarketplaceEntry) =>
  desktopPost<DesktopMarketplaceOperation>(
    device,
    "/desktop/plugins/marketplace/install",
    marketplaceRelease(entry),
  );
export const updateMarketplaceWasm = (device: DeviceId, entry: DesktopMarketplaceEntry) =>
  desktopPost<DesktopMarketplaceOperation>(
    device,
    "/desktop/plugins/marketplace/update",
    marketplaceRelease(entry),
  );

/** Discovery is separate from confirmation so OAuth and action review reuse existing MCP UI. */
export interface DesktopMarketplaceMcpConnectRequest {
  id: string;
  credentials?: Record<string, string>;
  executablePath?: string;
  oauth?: DesktopMcpConnectRequest["oauth"];
}

export const connectMarketplaceMcp = (
  device: DeviceId,
  request: DesktopMarketplaceMcpConnectRequest,
) =>
  desktopPost<DesktopMcpConnectResponse>(
    device,
    "/desktop/plugins/marketplace/mcp/connect",
    request,
  );

export const installMarketplaceMcpCandidate = (device: DeviceId, candidateId: string) =>
  desktopPost<DesktopMarketplaceOperation>(
    device,
    `/desktop/plugins/marketplace/mcp/candidates/${encodeURIComponent(candidateId)}/install`,
  );
/** Optional `icon-<variant>.svg` plugin icons for each color scheme. */
export type PluginIconVariant = "light" | "dark";
export const pluginIconUrl = (device: DeviceId, pluginId: string, variant?: PluginIconVariant) =>
  devicePath(device, pluginPath(pluginId, `/icon${variant ? `?variant=${variant}` : ""}`));
export const importPlugins = (
  device: DeviceId,
  files: File[],
  credentials: DesktopPluginCredentials,
) =>
  desktopPostForm<DesktopPluginImportResponse>(
    device,
    "/desktop/plugins/import",
    pluginFilesFormData(files, credentials),
  );
export const connectMcpServer = (device: DeviceId, request: DesktopMcpConnectRequest) =>
  desktopPost<DesktopMcpConnectResponse>(device, "/desktop/plugins/mcp/connect", request);
const mcpCandidatePath = (candidateId: string, suffix = "") =>
  `/desktop/plugins/mcp/candidates/${encodeURIComponent(candidateId)}${suffix}`;
export const getMcpCandidateStatus = (device: DeviceId, candidateId: string) =>
  desktopGet<DesktopMcpCandidateStatus>(device, mcpCandidatePath(candidateId, "/status"));
export const installMcpCandidate = (
  device: DeviceId,
  candidateId: string,
  request: DesktopMcpInstallRequest,
) => desktopPost<DesktopPlugin>(device, mcpCandidatePath(candidateId, "/install"), request);
export const cancelMcpCandidate = (device: DeviceId, candidateId: string) =>
  desktopPost<boolean>(device, mcpCandidatePath(candidateId, "/cancel"));
export const authorizeMcpPlugin = (device: DeviceId, pluginId: string) =>
  desktopPost<DesktopMcpAuthorization>(device, pluginPath(pluginId, "/mcp/authorize"));

const MCP_AUTHORIZATION_TIMEOUT_MS = 5 * 60 * 1000;

/**
 * Poll an OAuth candidate until completion, server error, five-minute timeout, or `isActive()`
 * cancellation.
 */
export async function waitForMcpCandidate(
  device: DeviceId,
  candidateId: string,
  isActive: () => boolean,
) {
  const deadline = Date.now() + MCP_AUTHORIZATION_TIMEOUT_MS;
  for (;;) {
    await new Promise((resolve) => setTimeout(resolve, 1000));
    if (Date.now() > deadline) throw new Error("MCP authorization timed out.");
    const status = await getMcpCandidateStatus(device, candidateId);
    if (status.status === "failed") throw new Error(status.error);
    if (status.status !== "pending") return status;
    // The callback closes its popup on success; check completion before cancellation.
    if (!isActive()) throw new Error("MCP authorization cancelled.");
  }
}
/** Re-run an installed HTTP MCP server's OAuth sign-in in `popup`, closing it either way. */
export async function reauthorizeMcp(
  device: DeviceId,
  pluginId: string,
  popup: ExternalPopupHandle,
  signal: AbortSignal,
) {
  try {
    const auth = await authorizeMcpPlugin(device, pluginId);
    if (signal.aborted) return;
    popup.navigate(auth.authorizationUrl);
    await waitForMcpCandidate(device, auth.candidateId, () => !signal.aborted && popup.isOpen());
  } finally {
    popup.close();
  }
}

export interface DesktopPluginConnectionState {
  kind: DesktopPluginConnectionKind;
  state: "connected" | "disconnected" | "expired";
  accountLabel?: string;
}

export type DesktopPluginConnectionStart =
  | {
      kind: "oauth";
      attemptId: string;
      authorizationUrl: string;
      expiresInMs: number;
    }
  | {
      kind: "pairing";
      attemptId: string;
      qrPngBase64: string;
    };

export interface DesktopPluginConnectionPoll {
  kind: DesktopPluginConnectionKind;
  state: "pending" | "connected" | "expired" | "failed";
  qrPngBase64?: string;
  accountLabel?: string;
  error?: string;
}

export const getPluginConnection = (device: DeviceId, pluginId: string, signal?: AbortSignal) =>
  desktopGet<DesktopPluginConnectionState>(device, pluginPath(pluginId, "/connection"), signal);

export const startPluginConnection = (device: DeviceId, pluginId: string) =>
  desktopPost<DesktopPluginConnectionStart>(device, pluginPath(pluginId, "/connection/start"));

export const pollPluginConnection = (device: DeviceId, pluginId: string, attemptId: string) =>
  desktopPost<DesktopPluginConnectionPoll>(device, pluginPath(pluginId, "/connection/status"), {
    attemptId,
  });

export const disconnectPluginConnection = (device: DeviceId, pluginId: string) =>
  desktopPost<DesktopPluginConnectionState>(device, pluginPath(pluginId, "/connection/disconnect"));

export async function waitForOAuthConnection(
  device: DeviceId,
  pluginId: string,
  attemptId: string,
  expiresInMs: number,
  isActive: () => boolean,
  signal: AbortSignal,
) {
  const deadline = performance.now() + expiresInMs;
  for (;;) {
    try {
      await delay(1000, signal);
    } catch {
      return;
    }
    if (!isActive()) throw new Error("Authorization cancelled.");
    if (performance.now() > deadline) throw new Error("OAuth authorization timed out.");
    const polled = await pollPluginConnection(device, pluginId, attemptId);
    if (signal.aborted) return;
    if (polled.state === "connected") return;
    if (polled.state === "expired") throw new Error("OAuth authorization expired. Connect again.");
    if (polled.state === "failed") {
      throw new Error(polled.error ?? "Authorization failed. Try connecting again.");
    }
  }
}

/**
 * Runs a full managed OAuth connection flow inside a popup opened synchronously
 * during a user click, closing the popup cleanly on completion, error, or abort.
 */
export async function connectOAuth(
  device: DeviceId,
  pluginId: string,
  popup: ExternalPopupHandle,
  signal: AbortSignal,
) {
  try {
    const started = await startPluginConnection(device, pluginId);
    if (signal.aborted) return;
    if (started.kind !== "oauth") {
      throw new Error("Plugin did not return an OAuth URL.");
    }
    popup.navigate(started.authorizationUrl);
    await waitForOAuthConnection(
      device,
      pluginId,
      started.attemptId,
      started.expiresInMs,
      () => popup.isOpen(),
      signal,
    );
  } finally {
    popup.close();
  }
}

export interface DesktopAuthWaitCancelResult {
  cancelled: boolean;
}

export const cancelConversationAuthWait = (
  device: DeviceId,
  conversationId: string,
  pluginId: string,
) =>
  desktopPost<DesktopAuthWaitCancelResult>(
    device,
    `/desktop/conversations/${encodeURIComponent(conversationId)}/auth-wait/${encodeURIComponent(pluginId)}/cancel`,
  );

export const setPluginEnabled = (device: DeviceId, pluginId: string, enabled: boolean) =>
  desktopPost<DesktopPlugin>(device, pluginPath(pluginId, "/set-enabled"), { enabled });
export const setPluginActionEnabled = (
  device: DeviceId,
  pluginId: string,
  actionName: string,
  enabled: boolean,
) =>
  desktopPost<DesktopPlugin>(
    device,
    pluginPath(pluginId, `/actions/${encodeURIComponent(actionName)}/set-enabled`),
    { enabled },
  );
export const deletePlugin = (device: DeviceId, pluginId: string) =>
  desktopPost<boolean>(device, pluginPath(pluginId, "/delete"));
export const deleteAllPlugins = (device: DeviceId) =>
  bulkDelete(device, "/desktop/plugins/delete-all");
export const listPluginSecrets = (device: DeviceId, pluginId: string) =>
  desktopGet<DesktopPluginSecretsResponse>(device, pluginPath(pluginId, "/secrets"));
export const setPluginSecret = (
  device: DeviceId,
  pluginId: string,
  secretName: string,
  value: string,
) =>
  desktopPost<DesktopPluginSecretsResponse>(
    device,
    pluginPath(pluginId, `/secrets/${encodeURIComponent(secretName)}`),
    { value },
  );

// Agent-engine record types live in `./desktopEvents` as valibot schemas
// (single source of truth, validated at the socket boundary and on fetch).

export interface DesktopProviderProfile {
  id: string;
  displayName: string;
  kind: string;
  baseUrl: string;
  builtin: boolean;
  configured: boolean;
  /** Last four characters of the saved key; empty if unavailable. */
  keyHint: string;
  keyLabel: string;
  keyPlaceholder: string;
  docUrl: string;
  icon: string;
  /** Whether the user gives Squire a key here; a signed-in provider takes none. */
  takesApiKey: boolean;
}

export interface DesktopProviders {
  profiles: DesktopProviderProfile[];
  defaultModel: ModelRef | null;
}

/** Sidebar and search page size. */
export const CONVERSATION_PAGE_SIZE = 50;

export interface ConversationStopResponse {
  stopped: boolean;
}

export interface ConversationSendNowResponse {
  ok: boolean;
}

export interface ConversationDeleteResponse {
  deleted: boolean;
}

const conversationPath = (id: string, suffix = "") =>
  `/desktop/conversations/${encodeURIComponent(id)}${suffix}`;

/**
 * Account-connection API types matching `server/src/account.rs`. The server handles enrollment;
 * the client starts it and reads status.
 */
export type AccountState =
  | "disconnected"
  | "awaitingApproval"
  | "connected"
  | "failed"
  | "expired"
  | "revoked";

export interface AccountStatus {
  state: AccountState;
  installationId?: string;
  accountId?: string;
  /** Server-provided approval URL while awaiting approval. */
  approvalUrl?: string;
  /** User-verification code while awaiting approval. */
  userCode?: string;
  /** Approval-link expiry in Unix seconds. */
  expiresAt?: number;
  /** Error from a failed, expired or revoked attempt. */
  error?: string;
}

/** Current connected account profile from Squire. */
export interface AccountProfile {
  name: string;
  /** Given name from Google sign-in; null for other registration methods. */
  givenName: string | null;
  email: string;
  /** Optional account-image URL from Google sign-in. */
  image: string | null;
  deviceName: string;
  os: string;
  /** Unix seconds. */
  connectedAt: number;
  manageUrl: string;
}

export interface AccountDisconnectResult {
  revokedRemotely: boolean;
  warning?: string;
}

export const getAccountStatus = (signal?: AbortSignal) =>
  localGet<AccountStatus>("/desktop/account", signal);
export const getAccountProfile = (signal?: AbortSignal) =>
  localGet<AccountProfile>("/desktop/account/profile", signal);
export const connectAccount = () => localPost<AccountStatus>("/desktop/account/connect");
/** Cancel approval, disconnect the account, or clear a failed attempt. */
export const disconnectAccount = () =>
  localPost<AccountDisconnectResult>("/desktop/account/disconnect");

/** Remote Access state from the local server. */
export type RemoteState =
  | "disabled"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "signedOut"
  | "revoked"
  | "incompatible";

/** One line in the Remote Access diagnostics event list. */
export interface RemoteEvent {
  /** Unix milliseconds. */
  at: number;
  tone: "info" | "success" | "error";
  text: string;
}

export interface RemoteStatus {
  state: RemoteState;
  enabled: boolean;
  accountConnected: boolean;
  deviceName: string;
  /** The operating system as people name it, such as "macOS 26.0". */
  os: string;
  mcpUrl: string;
  /** This computer's id on the hosted service, once it has registered. */
  deviceId: string | null;
  protocolVersion: number;
  /** Connection attempts since the last success; 0 while connected. */
  attempt: number;
  /** Unix milliseconds when the current socket opened, while connected. */
  connectedSince: number | null;
  /** Unix milliseconds of the last lease Squire sent. */
  lastLeaseAt: number | null;
  error?: string;
  errorAt: number | null;
  /** Newest first. */
  events: RemoteEvent[];
}

/** Remote Access on `device`. */
export const getRemoteStatus = (device: DeviceId, signal?: AbortSignal) =>
  desktopGet<RemoteStatus>(device, "/desktop/remote", signal);
/** Remote Access on the computer in front of the person, which this window always is. */
export const getThisDeviceStatus = (signal?: AbortSignal) =>
  localGet<RemoteStatus>("/desktop/remote", signal);
/** Only the computer itself turns it off: a controller's tunnel to it rides on it. */
export const setRemoteEnabled = (enabled: boolean) =>
  localPost<RemoteStatus>("/desktop/remote/set-enabled", { enabled });

export interface PairingIdentity {
  publicKey: string;
  fingerprint: string;
  /** Unix seconds. */
  createdAt: number;
}

export interface PairingIdentityResponse {
  identity: PairingIdentity;
  name: string;
  /** Device kind; absent until the server reports it. */
  kind?: string | null;
}

export interface PairingInvitation {
  pairingString: string;
  /** Unix seconds. */
  expiresAt: number;
  fingerprint: string;
}

/** A trusted or pending device; invitations also carry `id`. */
export interface PairedDevice {
  id?: string;
  publicKey: string;
  fingerprint: string;
  name: string;
  /** Device kind; absent until the server reports it. */
  kind?: string | null;
  /** Unix seconds. */
  createdAt: number;
  /** Unix seconds. */
  lastUsedAt?: number;
  /** Unix seconds. */
  expiresAt?: number;
}

export interface PairedDevices {
  controllers: PairedDevice[];
  targets: PairedDevice[];
  pendingPairings: PairedDevice[];
  invitations: PairedDevice[];
}

export interface PairingAccepted {
  accepted: boolean;
  /** False when the same string was already accepted. */
  changed: boolean;
  state: "pending";
}

export interface UnpairedDevice {
  removed: boolean;
  fingerprint: string;
}

export const getPairingIdentity = (signal?: AbortSignal) =>
  localGet<PairingIdentityResponse>("/desktop/remote/identity", signal);
export const createPairingInvitation = () =>
  localPost<PairingInvitation>("/desktop/remote/invitations");
export const acceptPairingString = (pairingString: string) =>
  localPost<PairingAccepted>("/desktop/remote/pair", { pairingString });
export const getPairedDevices = (signal?: AbortSignal) =>
  localGet<PairedDevices>("/desktop/remote/devices", signal);
export const unpairDevice = (selector: string) =>
  localPost<UnpairedDevice>("/desktop/remote/unpair", { selector });

export interface SshSettings {
  supported: boolean;
  enabled: boolean;
}

export interface SshSession {
  id: string;
  /** Matches the controller's `PairedDevice.fingerprint`. */
  controllerFingerprint: string;
  controllerName: string;
  controllerKind: string | null;
  startedAt: number;
}

export interface SshSessions {
  sessions: SshSession[];
}

export const getSshSettings = (signal?: AbortSignal) =>
  localGet<SshSettings>("/desktop/remote/ssh/settings", signal);
export const setSshEnabled = (enabled: boolean) =>
  localPost<void>("/desktop/remote/ssh/settings", { enabled });
export const getSshSessions = (signal?: AbortSignal) =>
  localGet<SshSessions>("/desktop/remote/ssh/sessions", signal);
export const endSshSession = (id: string) =>
  localPost<void>(`/desktop/remote/ssh/sessions/${encodeURIComponent(id)}/end`);

/** One computer on the account, as the hosted service lists it. */
export interface AccountDevice {
  id: string;
  name: string;
  online: boolean;
  /** Device kind; absent until the service reports it. */
  kind?: string | null;
  /** Whether this computer controls it. */
  paired: boolean;
}

export interface AccountDevicesResponse {
  devices: AccountDevice[];
}

/** Every computer on the account, including the ones this one does not control. */
export const getAccountDevices = (signal?: AbortSignal) =>
  localGet<AccountDevicesResponse>("/desktop/remote/account-devices", signal);

export interface ChatGPTStatus {
  pending: boolean;
  error: string | null;
  connected: boolean;
  verificationUri: string | null;
  userCode: string | null;
}
export interface ChatGPTSignInResult {
  started: boolean;
}
export interface ChatGPTSignOutResult {
  signedOut: boolean;
}
export const getChatGPTStatus = (device: DeviceId) =>
  desktopGet<ChatGPTStatus>(device, "/desktop/chatgpt/status");
export const startChatGPTSignIn = (device: DeviceId) =>
  desktopPost<ChatGPTSignInResult>(device, "/desktop/chatgpt/start", {});
export const signOutChatGPT = (device: DeviceId) =>
  desktopPost<ChatGPTSignOutResult>(device, "/desktop/chatgpt/signout", {});
export const getAgentProviders = (device: DeviceId, signal?: AbortSignal) =>
  desktopGet<DesktopProviders>(device, "/desktop/providers", signal);
export const listConversations = (
  device: DeviceId,
  signal?: AbortSignal,
  query = "",
  after: string | null = null,
) => {
  const params = new URLSearchParams({ limit: String(CONVERSATION_PAGE_SIZE), q: query });
  if (after !== null) {
    params.set("after", after);
  }
  return desktopGet(device, `/desktop/conversations?${params}`, signal).then((data) =>
    v.parse(ConversationListResponseSchema, data),
  );
};
export interface StartConversationInput {
  text: string;
  modelRef?: ModelRef | null;
  nativeOptions?: unknown;
  attachments?: AttachmentInput[];
  clientMessageId?: string;
}

export const startConversation = (device: DeviceId, message: StartConversationInput) =>
  desktopPost<DesktopConversation>(device, "/desktop/conversations", message);
export const getConversation = (device: DeviceId, id: string, signal?: AbortSignal) =>
  desktopGet(device, conversationPath(id), signal).then((data) =>
    v.parse(ConversationSnapshotSchema, data),
  );
export const sendConversationMessage = (
  device: DeviceId,
  id: string,
  text: string,
  modelRef?: ModelRef | null,
  nativeOptions?: unknown,
  attachments: AttachmentInput[] = [],
  clientMessageId?: string,
) =>
  desktopPost<ConversationMessage>(device, conversationPath(id, "/messages"), {
    text,
    modelRef,
    nativeOptions,
    attachments,
    clientMessageId,
  });
export const stopConversation = (device: DeviceId, id: string) =>
  desktopPost<ConversationStopResponse>(device, conversationPath(id, "/stop"));
export const sendQueuedNow = (device: DeviceId, id: string) =>
  desktopPost<ConversationSendNowResponse>(device, conversationPath(id, "/queued/send-now"));
export const deleteQueuedMessage = (device: DeviceId, id: string, messageId: string) =>
  desktopPost<ConversationDeleteResponse>(
    device,
    conversationPath(id, `/queued/${encodeURIComponent(messageId)}/delete`),
  );

export const cancelConversationJob = (device: DeviceId, conversation: string, job: string) =>
  desktopPost(device, conversationPath(conversation, `/jobs/${encodeURIComponent(job)}/cancel`));

/** Tool-result attachment served from conversation storage. */

export interface AttachmentInput {
  name: string;
  mimeType: string;
  data: string;
  width?: number;
  height?: number;
}
export interface ModelMetadata {
  contextWindow: number;
  maxOutput: number;
  tools: boolean;
  vision: boolean;
  reasoningStyle: string;
  inputPrice: number | null;
  outputPrice: number | null;
  /** Optional catalog display name. */
  name?: string | null;
  /** Supported reasoning levels in ascending order. */
  reasoningLevels?: string[];
  /** Model-default reasoning level when no override is set. */
  reasoningDefault?: string | null;
}
export interface ModelPrefs {
  hidden: boolean;
  alias: string | null;
  nativeOptions: unknown;
  metadata: ModelMetadata | null;
}
export interface ModelInfo {
  id: string;
  metadata: ModelMetadata;
  prefs: ModelPrefs;
}
export interface ProfileInput {
  id?: string;
  kind: string;
  displayName: string;
  baseUrl: string;
  apiKey?: string;
  sessionHeader?: string | null;
}
const providerPath = (id: string, suffix = "") =>
  `/desktop/providers/${encodeURIComponent(id)}${suffix}`;

export const createProvider = (device: DeviceId, input: ProfileInput) =>
  desktopPost<DesktopProviderProfile>(device, "/desktop/providers", input);
export const updateProvider = (device: DeviceId, id: string, input: ProfileInput) =>
  desktopPost<DesktopProviderProfile>(device, providerPath(id, "/update"), input);
export const deleteProvider = (device: DeviceId, id: string) =>
  desktopPost<ConversationDeleteResponse>(device, providerPath(id, "/delete"));
export interface ModelPageOptions {
  q?: string;
  limit?: number;
  /** The previous page's `nextCursor`. */
  after?: string | null;
  /** Include a model ID even when it falls outside the requested page. */
  include?: string | null;
  /** Bypass the cached model list and query the provider. */
  refresh?: boolean;
}

/** List a provider's models; omit `limit` to return the complete list. */
export const discoverModels = (
  device: DeviceId,
  profile: string,
  signal?: AbortSignal,
  options: ModelPageOptions = {},
) => {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries({ ...options, refresh: options.refresh || null })) {
    if (value !== undefined && value !== null && value !== "") params.set(key, String(value));
  }
  const query = params.size === 0 ? "" : `?${params}`;
  return desktopGet<ModelListResponse>(device, providerPath(profile, `/models${query}`), signal);
};
export const saveModelPrefs = (device: DeviceId, model: ModelRef, prefs: ModelPrefs) =>
  desktopPost(
    device,
    `/desktop/models/${encodeURIComponent(model.profileId)}/${encodeURIComponent(model.modelId)}`,
    prefs,
  );
export const markConversationSeen = (device: DeviceId, id: string, throughSeq: number) =>
  desktopPost<DesktopConversation>(device, conversationPath(id, "/seen"), { throughSeq });
/** Rewrite a sent message and rerun from it on `modelRef`, the model picked in the composer. */
export const editConversationMessage = (
  device: DeviceId,
  id: string,
  mid: string,
  text: string,
  modelRef?: ModelRef | null,
  nativeOptions?: unknown,
) =>
  desktopPost<ConversationMessage>(
    device,
    conversationPath(id, `/messages/${encodeURIComponent(mid)}/edit`),
    { text, modelRef, nativeOptions },
  );
export const editQueuedMessage = (device: DeviceId, id: string, mid: string, text: string) =>
  desktopPost<ConversationMessage>(
    device,
    conversationPath(id, `/queued/${encodeURIComponent(mid)}/edit`),
    { text },
  );
export const branchConversation = (device: DeviceId, id: string, mid: string) =>
  desktopPost<DesktopConversation>(
    device,
    conversationPath(id, `/messages/${encodeURIComponent(mid)}/branch`),
  );
export const renameConversation = (device: DeviceId, id: string, title: string) =>
  desktopPost<DesktopConversation>(device, conversationPath(id, "/rename"), { title });
export const pinConversation = (device: DeviceId, id: string, pinned: boolean) =>
  desktopPost<DesktopConversation>(device, conversationPath(id, "/pin"), { pinned });
export const deleteConversation = (device: DeviceId, id: string) =>
  desktopPost<ConversationDeleteResponse>(device, conversationPath(id, "/delete"));
export const deleteAllConversations = (device: DeviceId) =>
  bulkDelete(device, "/desktop/conversations/delete-all");
export const deleteAllThreads = (device: DeviceId) =>
  bulkDelete(device, "/desktop/threads/delete-all");

/** Capabilities shared by all models from a provider. */
export interface CommonCapabilities {
  tools: boolean;
  vision: boolean;
}

export interface ModelListResponse {
  models: ModelInfo[];
  /** Total matches across all pages. */
  total: number;
  nextCursor: string | null;
  common: CommonCapabilities;
}

export const getConversationMessages = (
  device: DeviceId,
  id: string,
  before: number,
  signal?: AbortSignal,
) =>
  desktopGet(device, conversationPath(id, `/messages?before=${before}`), signal).then((data) =>
    v.parse(MessagePageSchema, data),
  );

interface ConversationMessagePart {
  type: string;
  text?: string;
}

/** Retrieve a committed assistant message's text and reasoning on demand. */
export const getConversationMessageParts = (
  device: DeviceId,
  id: string,
  messageId: string,
  signal?: AbortSignal,
) =>
  desktopGet<ConversationMessagePart[]>(
    device,
    conversationPath(id, `/messages/${encodeURIComponent(messageId)}/payload`),
    signal,
  );

/** Full arguments, output and model text for one tool call. */
export interface ToolCallPayload {
  args: unknown;
  result: unknown;
}
export const getConversationCall = (
  device: DeviceId,
  id: string,
  call: string,
  signal?: AbortSignal,
) =>
  desktopGet<ToolCallPayload>(
    device,
    conversationPath(id, `/tool-calls/${encodeURIComponent(call)}`),
    signal,
  );
export const blobAttachmentUrl = (device: DeviceId, hash: string) =>
  devicePath(device, `/attachments/${encodeURIComponent(hash)}`);

export interface BrowserApplication {
  executable: string;
  label: string;
  family: string;
}
export interface BrowserSettingsResponse {
  browsers: BrowserApplication[];
  selected: string;
  initialized: boolean;
  graphical: boolean;
}
export interface BrowserSettingsChange {
  action: "open" | "reset" | "select";
  executable?: string;
  confirm?: boolean;
}
/** Set `refresh` to detect installed browsers again instead of using cached results. */
export const getBrowserSettings = (device: DeviceId, signal?: AbortSignal, refresh = false) =>
  desktopGet<BrowserSettingsResponse>(
    device,
    refresh ? "/desktop/browser?refresh=true" : "/desktop/browser",
    signal,
  );
interface BrowserSettingsResult {
  saved?: boolean;
  opened?: boolean;
}
export const changeBrowserSettings = (device: DeviceId, change: BrowserSettingsChange) =>
  desktopPost<BrowserSettingsResult>(device, "/desktop/browser", change);

export type AcpStatus =
  | "checking"
  | "ready"
  | "auth_required"
  | "missing"
  | "incompatible"
  | "installing"
  | "error";
export type AcpAuthState = "unknown" | "authenticated" | "auth_required";

export interface AcpResolvedRuntime {
  /** `detected`: the `agy` Squire found. `custom`: the command set under Advanced. */
  kind: "detected" | "custom";
  command: string;
  args: string[];
}

export interface AcpAuthMethod {
  id: string;
  name: string;
  description: string | null;
  terminal: boolean;
}

export interface AcpCapabilities {
  loadSession: boolean;
  resumeSession: boolean;
  imagePrompt: boolean;
  logout: boolean;
  httpMcp: boolean;
  systemPrompt: boolean;
  additionalDirectories: boolean;
  deleteSession: boolean;
  forkSession: boolean;
}

export interface AcpAdapterInfo {
  name: string | null;
  version: string | null;
  capabilities: AcpCapabilities;
  authMethods: AcpAuthMethod[];
}

export interface AcpProbeState {
  runtime: AcpResolvedRuntime | null;
  adapter: AcpAdapterInfo | null;
  adapterVerified: boolean;
  detail: string;
  authState: AcpAuthState;
  error: string | null;
}

/** A terminal command that signs in to an agent, by sign-in method. */
export interface AcpSignInCommand {
  method: "claudeai" | "console";
  command: string;
}

/** Which agent an ACP profile runs. */
export type AcpDriver = "antigravity" | "claude_agent";

export interface AcpStatusView {
  status: AcpStatus;
  driver: AcpDriver;
  command: string | null;
  args: string[];
  hasApiKey: boolean;
  /** Whether the vendor publishes an installer for this computer's platform. */
  canInstall: boolean;
  probe: AcpProbeState | null;
  /** Terminal commands that sign in to an agent the user signs in to themselves, quoted for that computer's shell. */
  signInCommands: AcpSignInCommand[];
}

export interface UpdateAcpConfigInput {
  command?: string | null;
  args?: string[];
  apiKey?: string;
}

export interface AcpAuthRequest {
  methodId: string;
  apiKey?: string;
}

const acpPath = (profileId: string, suffix: string) =>
  `/desktop/acp/${encodeURIComponent(profileId)}${suffix}`;

export const getAcpStatus = (device: DeviceId, profileId: string, signal?: AbortSignal) =>
  desktopGet<AcpStatusView>(device, acpPath(profileId, "/status"), signal);

export const probeAcpProvider = (device: DeviceId, profileId: string) =>
  desktopPost<AcpStatusView>(device, acpPath(profileId, "/probe"));

export const updateAcpConfig = (device: DeviceId, profileId: string, input: UpdateAcpConfigInput) =>
  desktopPost<AcpStatusView>(device, acpPath(profileId, "/config"), input);

/** Installs or updates the Antigravity CLI with Google's official installer. */
export const installAcpCli = (device: DeviceId, profileId: string) =>
  desktopPost<AcpStatusView>(device, acpPath(profileId, "/install"));

export const authenticateAcpProvider = (
  device: DeviceId,
  profileId: string,
  body: AcpAuthRequest,
) => desktopPost<AcpStatusView>(device, acpPath(profileId, "/authenticate"), body);

export const logoutAcpProvider = (device: DeviceId, profileId: string) =>
  desktopPost<AcpStatusView>(device, acpPath(profileId, "/logout"));

export type DesktopUpdateState =
  | "idle"
  | "checking"
  | "downloading"
  | "installing"
  | "restarting"
  | "restart_required"
  | "failed";

export interface DesktopUpdateStatus {
  currentVersion: string;
  latestVersion: string | null;
  updateAvailable: boolean;
  canUpdate: boolean;
  state: DesktopUpdateState;
  percent: number | null;
  error: string | null;
  checkedAt: string | null;
}

export const getUpdateStatus = () => localGet<DesktopUpdateStatus>("/desktop/update");
export const checkForUpdates = () => localPost<DesktopUpdateStatus>("/desktop/update/check");
export const applyUpdate = () => localPost<DesktopUpdateStatus>("/desktop/update/apply");

export const markNotificationRead = (device: DeviceId, id: string) =>
  desktopPost(device, `/desktop/notifications/${encodeURIComponent(id)}/read`).then(
    () => undefined,
  );

/* --- Routines --- */

export interface CreateRoutineInput {
  name: string;
  instruction: string;
  conversationMode: ConversationMode;
  readOnly: boolean;
  modelRef?: ModelRef | null;
  triggers: TriggerInput[];
}

export interface UpdateRoutineInput {
  name?: string;
  instruction?: string;
  modelRef?: ModelRef | null;
}

/** A replacement spec for one saved trigger. */
export type TriggerUpdate = TriggerInput & { id: number };

/** Every change from the routine sheet; the computer applies it all or nothing. */
export interface RoutineBatchEdit extends UpdateRoutineInput {
  addTriggers?: TriggerInput[];
  updateTriggers?: TriggerUpdate[];
  removeTriggerIds?: number[];
}

export interface ListRoutinesParams {
  tab: RoutineTab;
  q?: string;
  limit?: number;
  offset?: number;
}

interface FilterValuesResponse {
  values: string[];
}

interface DescribeTriggerResponse {
  summary: string;
}

const routinePath = (id: string, suffix = "") =>
  `/desktop/routines/${encodeURIComponent(id)}${suffix}`;

export const listRoutines = (
  device: DeviceId,
  params: ListRoutinesParams,
  signal?: AbortSignal,
): Promise<RoutineListResponse> => {
  const query = new URLSearchParams({
    tab: params.tab,
    limit: String(params.limit ?? 100),
    offset: String(params.offset ?? 0),
  });
  if (params.q) query.set("q", params.q);
  return desktopGet(device, `/desktop/routines?${query.toString()}`, signal).then((raw) =>
    v.parse(RoutineListResponseSchema, raw),
  );
};

export const getRoutine = (
  device: DeviceId,
  id: string,
  signal?: AbortSignal,
): Promise<RoutineRecord> =>
  desktopGet(device, routinePath(id), signal).then((raw) => v.parse(RoutineRecordSchema, raw));

export const createRoutine = (
  device: DeviceId,
  input: CreateRoutineInput,
): Promise<RoutineRecord> =>
  desktopPost(device, "/desktop/routines", input).then((raw) => v.parse(RoutineRecordSchema, raw));

export const updateRoutine = (
  device: DeviceId,
  id: string,
  edit: RoutineBatchEdit,
): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/update"), edit).then((raw) =>
    v.parse(RoutineRecordSchema, raw),
  );

export const runRoutineNow = (device: DeviceId, id: string): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/run")).then((raw) => v.parse(RoutineRecordSchema, raw));

export const pauseRoutine = (device: DeviceId, id: string): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/pause")).then((raw) => v.parse(RoutineRecordSchema, raw));

export const resumeRoutine = (device: DeviceId, id: string): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/resume")).then((raw) => v.parse(RoutineRecordSchema, raw));

export const archiveRoutine = (device: DeviceId, id: string): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/archive")).then((raw) => v.parse(RoutineRecordSchema, raw));

export const unarchiveRoutine = (device: DeviceId, id: string): Promise<RoutineRecord> =>
  desktopPost(device, routinePath(id, "/unarchive")).then((raw) =>
    v.parse(RoutineRecordSchema, raw),
  );

export const deleteRoutine = (device: DeviceId, id: string): Promise<void> =>
  desktopPost(device, routinePath(id, "/delete")).then(() => undefined);

export const listRoutineEventSources = (
  device: DeviceId,
  signal?: AbortSignal,
): Promise<EventSourcesResponse> =>
  desktopGet(device, "/desktop/routines/event-sources", signal).then((raw) =>
    v.parse(EventSourcesResponseSchema, raw),
  );

export const listRoutineEventFilterValues = (
  device: DeviceId,
  pluginId: string,
  eventType: string,
  field: string,
  signal?: AbortSignal,
): Promise<string[]> => {
  const query = new URLSearchParams({ eventType, field });
  return desktopGet<FilterValuesResponse>(
    device,
    `/desktop/routines/event-sources/${encodeURIComponent(pluginId)}/values?${query.toString()}`,
    signal,
  ).then((res) => res.values);
};

export const describeRoutineTrigger = (device: DeviceId, input: TriggerInput): Promise<string> =>
  desktopPost<DescribeTriggerResponse>(device, "/desktop/routines/triggers/describe", input).then(
    (res) => res.summary,
  );

export const listConversationRuns = (
  device: DeviceId,
  conversationId: string,
  limit = 50,
  signal?: AbortSignal,
): Promise<ConversationRun[]> =>
  desktopGet(
    device,
    `/desktop/conversations/${encodeURIComponent(conversationId)}/runs?limit=${limit}`,
    signal,
  ).then((raw) => v.parse(ConversationRunsResponseSchema, raw).runs);
