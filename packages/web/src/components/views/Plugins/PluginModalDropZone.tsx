import type { Cell } from "retend";
import { FileUpload, Icon } from "squire-ui";

import classes from "./Plugins.module.css";

interface PluginModalDropZoneProps {
  files: Cell<File[]>;
  onFilesChange: (next: File[]) => void;
}

export function PluginModalDropZone(props: PluginModalDropZoneProps) {
  const { files, onFilesChange } = props;

  const changeFiles = (next: ReadonlyArray<File>) => {
    onFilesChange(Array.from(next));
  };

  return (
    <FileUpload value={files} accept=".zip,application/zip" multiple onChange={changeFiles}>
      <FileUpload.Dropzone class={classes.pluginDropZone}>
        <Icon name="folder" aria-hidden="true" class={classes.pluginDropIcon} />
        <p>Drop plugin packages here.</p>
        <FileUpload.Trigger class={classes.pluginChooseButton}>
          <Icon name="upload" aria-hidden="true" />
          Choose .zip files
        </FileUpload.Trigger>
      </FileUpload.Dropzone>
    </FileUpload>
  );
}
