import { Cell, If, Switch } from "retend";
import { Field, ModalHeading, Select } from "squire-ui";

import { DevicePicker } from "@/components/ui/Device/DevicePicker";
import type { DeviceId } from "@/platform/deviceScope";
import { useDevices } from "@/scopes/DevicesScope";

import type { McpConnectDraft } from "./PluginModalDrafts";
import { HttpFields } from "./PluginModalMcpHttpFields";
import { StdioFields } from "./PluginModalMcpStdioFields";

import classes from "./Plugins.module.css";

interface McpFormProps {
  device: Cell<DeviceId>;
  onDeviceChange: (device: DeviceId) => void;
  draft: McpConnectDraft;
}

export function McpForm(props: McpFormProps) {
  const { device, onDeviceChange, draft } = props;
  const { multiple } = useDevices();
  const { transport } = draft;
  const showAdvanced = Cell.source(false);
  const advancedLabel = Cell.derived(() =>
    transport.get() === "streamable_http"
      ? "Advanced (optional headers)"
      : "Advanced (optional environment)",
  );
  const selectTransport = (next: "streamable_http" | "stdio") => {
    transport.set(next);
    showAdvanced.set(false);
  };

  const toggleAdvanced = () => {
    showAdvanced.set(!showAdvanced.get());
  };

  return (
    <>
      <ModalHeading
        title="Add MCP Connector"
        subtitle="Connect an MCP server to add its tools to Squire."
      />
      {If(multiple, () => (
        <Field id="mcp-device" class={classes.mcpDeviceField}>
          <Field.Label class={classes.mcpDeviceLabel}>Computer</Field.Label>
          <DevicePicker
            id="mcp-device-select"
            value={device}
            label="Computer"
            onChange={onDeviceChange}
          />
        </Field>
      ))}
      <Field id="mcp-transport" class={classes.mcpDeviceField}>
        <Field.Label class={classes.mcpDeviceLabel}>Connection</Field.Label>
        <Select<"streamable_http" | "stdio">
          id="mcp-transport-select"
          value={transport}
          onChange={selectTransport}
        >
          <Select.Option value="streamable_http">Remote</Select.Option>
          <Select.Option value="stdio">Local</Select.Option>
        </Select>
      </Field>
      {Switch(transport, {
        streamable_http: () => (
          <HttpFields
            draft={draft}
            showAdvanced={showAdvanced}
            advancedLabel={advancedLabel}
            onToggle={toggleAdvanced}
          />
        ),
        stdio: () => (
          <StdioFields
            draft={draft}
            showAdvanced={showAdvanced}
            advancedLabel={advancedLabel}
            onToggle={toggleAdvanced}
          />
        ),
      })}
    </>
  );
}
