import { Cell, For, If, Switch } from "retend";

import { ErrorToast } from "@/components/ui/ErrorToast";
import { connectMcpServer, importPlugins, installMcpCandidate } from "@/platform/desktopClient";
import type { DesktopMcpAuthorization, DesktopPluginCredentials } from "@/platform/desktopClient";
import { LOCAL_DEVICE, type DeviceId } from "@/platform/deviceScope";
import { openExternalUrl } from "@/platform/host";
import { previewPluginPackage } from "@/platform/pluginPackage";
import { useDevices } from "@/scopes/DevicesScope";
import { deviceLabel, usePluginState } from "@/scopes/PluginScope";
import { errorMessage } from "@/utils/misc";

import { useMcpCandidateFlow } from "./PluginMcpCandidateFlow";
import { PluginModalActions } from "./PluginModalActions";
import { PluginModalDeviceStep } from "./PluginModalDeviceStep";
import {
  buildMcpConnectRequest,
  createMcpConnectDraft,
  createMcpReviewDraft,
  createSecretDraftStore,
} from "./PluginModalDrafts";
import { PluginModalFileStep } from "./PluginModalFileStep";
import { PluginModalMcpAuthorizeStep } from "./PluginModalMcpAuthorizeStep";
import { McpForm } from "./PluginModalMcpForm";
import { PluginModalMcpReviewStep } from "./PluginModalMcpReviewStep";
import { PluginModalSecretsStep } from "./PluginModalSecretsStep";

import classes from "./Plugins.module.css";

export type PluginModalStep = "devices" | "files" | "secrets" | "mcp-authorize" | "mcp-review";
export type PluginModalMode = "package" | "mcp";

interface PluginModalProps {
  mode: PluginModalMode;
  onCancel: () => void;
  onInstalled: () => void;
}

/** How one computer's import ended; `error` is null when its Plugins went in. */
interface ImportOutcome {
  device: DeviceId;
  error: string | null;
}

/** One line of the report shown after an import, named for people rather than by id. */
interface ImportReportRow extends ImportOutcome {
  name: string;
  installed: boolean;
}

function usePluginModal(props: PluginModalProps) {
  const { mode, onCancel, onInstalled } = props;
  const { devices, reloadDevice } = usePluginState();
  const { multiple } = useDevices();
  const files = Cell.source<File[]>([]);
  // A ZIP import asks which computers first, and starts on this one. A connector is added to
  // exactly one computer, chosen in the same step as its details.
  const targets = Cell.source<DeviceId[]>([LOCAL_DEVICE]);
  const mcpDevice = Cell.source<DeviceId>(LOCAL_DEVICE);
  const step = Cell.source<PluginModalStep>(mode === "mcp" ? "files" : "devices");
  const installMessage = Cell.source<string | null>(null);
  const outcomes = Cell.source<ImportOutcome[]>([]);
  const mcp = useMcpCandidateFlow(mcpDevice);
  const { candidate, authorization } = mcp;
  const mcpDraft = createMcpConnectDraft();
  const reviewDraft = createMcpReviewDraft();
  const secrets = createSecretDraftStore();

  candidate.listen((current) => {
    if (current !== null) reviewDraft.seed(current);
  });

  const previews = Cell.derivedAsync(async (get) => {
    const pluginFiles = get(files);
    if (pluginFiles.length === 0) return [];
    // Preview the archive locally; upload it only during installation.
    return Promise.all(pluginFiles.map(previewPluginPackage));
  });
  const secretPlugins = Cell.derivedAsync(async (get) =>
    (await get(previews)).flatMap((preview) =>
      preview.plugin?.secrets.length
        ? [{ iconDataUrls: preview.iconDataUrls, plugin: preview.plugin }]
        : [],
    ),
  );
  // Nothing is reported until an import has run, and an empty result is not a report.
  const outcomeLabels = Cell.derived<ImportReportRow[] | null>(() => {
    const results = outcomes.get();
    if (results.length === 0) return null;
    return results.map((outcome) => ({
      ...outcome,
      name: deviceLabel(devices.get(), outcome.device),
      installed: outcome.error === null,
    }));
  });

  const close = () => {
    mcp.clear(true);
    onCancel();
  };

  async function installArchives(): Promise<void> {
    const credentials: DesktopPluginCredentials = {};
    for (const preview of await previews.get()) {
      const plugin = preview.plugin;
      if (!plugin) continue;
      const values: Record<string, string> = {};
      for (const secret of plugin.secrets) {
        const value = secrets.get(plugin.id, secret.name);
        if (value !== "") values[secret.name] = value;
      }
      if (Object.keys(values).length) credentials[preview.fileName] = values;
    }
    const results: ImportOutcome[] = [];
    // One computer at a time, so a failure names the computer it belongs to.
    for (const device of targets.get()) {
      try {
        const response = await importPlugins(device, files.get(), credentials);
        const failure = response.results.find((result) => result.status === "error");
        if (failure) {
          results.push({ device, error: failure.error ?? "Could not install these Plugins." });
          continue;
        }
        reloadDevice(device);
        results.push({ device, error: null });
      } catch (cause) {
        results.push({ device, error: errorMessage(cause) });
      }
    }
    outcomes.set(results);
    if (results.every((result) => result.error === null)) {
      onInstalled();
      close();
    }
  }

  async function awaitAuthorization(current: DesktopMcpAuthorization): Promise<void> {
    if (await mcp.wait(current)) step.set("mcp-review");
  }

  async function connectMcp(): Promise<void> {
    const token = mcp.attempt.get();
    const response = await connectMcpServer(mcpDevice.get(), buildMcpConnectRequest(mcpDraft));
    if (await mcp.accept(response, token, () => step.set("mcp-authorize"))) {
      step.set("mcp-review");
    }
  }

  const task = Cell.task(async () => {
    Cell.batch(() => {
      installMessage.set(null);
      outcomes.set([]);
    });
    switch (step.get()) {
      case "devices":
        if (targets.get().length === 0) {
          installMessage.set("Choose at least one computer.");
          return;
        }
        step.set("files");
        return;
      case "files":
        if (mode === "mcp") {
          await connectMcp();
          return;
        }
        if ((await secretPlugins.get()).length > 0) {
          step.set("secrets");
          return;
        }
        await installArchives();
        return;
      case "secrets":
        await installArchives();
        return;
      case "mcp-authorize": {
        // After timeout or failure, resume polling the existing candidate when submit reopens
        // sign-in.
        const current = authorization.get();
        if (!current) return;
        await awaitAuthorization(current);
        return;
      }
      case "mcp-review": {
        const current = candidate.get();
        if (!current) throw new Error("MCP connection candidate is missing.");
        const version = reviewDraft.version.get().trim();
        await installMcpCandidate(mcpDevice.get(), current.candidateId, {
          name: reviewDraft.name.get().trim(),
          version: version || null,
          description: reviewDraft.description.get().trim(),
          themeColor: reviewDraft.themeColor.get().trim(),
          iconSrc: reviewDraft.iconSrc.get().trim() || null,
        });
        reloadDevice(mcpDevice.get());
        onInstalled();
        close();
        return;
      }
    }
  });

  const submit = () => {
    // Open the authorization popup during submit to avoid popup blocking.
    const authorizationUrl =
      step.get() === "mcp-authorize" && authorization.get()?.authorizationUrl;
    if (authorizationUrl) openExternalUrl(authorizationUrl);
    void task.runWith(null);
  };

  return {
    task,
    authorization,
    candidate,
    close,
    files,
    installMessage,
    mcpDevice,
    mcpDraft,
    reviewDraft,
    secrets,
    outcomeLabels,
    multiple,
    previews,
    secretPlugins,
    step,
    submit,
    targets,
  };
}

export function PluginModal(props: PluginModalProps) {
  const { mode, onCancel, onInstalled } = props;
  const modal = usePluginModal({ mode, onCancel, onInstalled });
  const error = Cell.derived(
    () => modal.installMessage.get() ?? modal.task.error.get()?.message ?? null,
  );

  return (
    <form class={classes.addPluginModal} onSubmit--prevent={modal.submit}>
      <div class={classes.modalBody}>
        {Switch(modal.step, {
          devices: () => (
            <PluginModalDeviceStep
              targets={modal.targets}
              onTargetsChange={(next) => modal.targets.set(next)}
            />
          ),
          files: () =>
            mode === "mcp" ? (
              <McpForm
                device={modal.mcpDevice}
                draft={modal.mcpDraft}
                onDeviceChange={(next) => modal.mcpDevice.set(next)}
              />
            ) : (
              <PluginModalFileStep
                files={modal.files}
                previews={modal.previews}
                onFilesChange={(next) => modal.files.set(next)}
              />
            ),
          secrets: () => (
            <PluginModalSecretsStep plugins={modal.secretPlugins} secrets={modal.secrets} />
          ),
          "mcp-authorize": () =>
            If(modal.authorization, (authorization) => (
              <PluginModalMcpAuthorizeStep authorization={authorization} />
            )),
          "mcp-review": () =>
            If(modal.candidate, (candidate) => (
              <PluginModalMcpReviewStep candidate={candidate} draft={modal.reviewDraft} />
            )),
        })}
        {If(modal.outcomeLabels, (outcomes) => (
          <ul class={classes.importReport}>
            {For(
              outcomes,
              (outcome) => (
                <li data-installed={outcome.installed}>
                  {If(modal.multiple, () => (
                    <strong>{outcome.name}</strong>
                  ))}
                  <span>{outcome.error ?? "Installed"}</span>
                </li>
              ),
              { key: "device" },
            )}
          </ul>
        ))}
      </div>
      <footer class={classes.modalFooter}>
        <ErrorToast error={error} />
        <PluginModalActions
          isBusy={modal.task.pending}
          step={modal.step}
          mode={mode}
          onCancel={modal.close}
        />
      </footer>
    </form>
  );
}
