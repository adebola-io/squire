import { Cell, If } from "retend";
import { Icon } from "squire-ui";

import type { DesktopDirectoryEntry } from "@/platform/desktopClient";

import classes from "./WorkspaceFileExplorerModal.module.css";

interface WorkspaceDirectoryRowProps {
  directory: DesktopDirectoryEntry;
  selectedPaths: Cell<string[]>;
  controlsBusy: Cell<boolean>;
  onToggle: () => void;
  onOpen: () => void;
}

export function WorkspaceDirectoryRow(props: WorkspaceDirectoryRowProps) {
  const { directory, selectedPaths, controlsBusy, onToggle, onOpen } = props;
  const selected = Cell.derived(() => {
    return selectedPaths.get().includes(directory.path);
  });
  const handleKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "ArrowRight") return;
    onOpen();
  };

  return (
    <li>
      <button
        type="button"
        title={`${directory.name}. Double-click or press Right Arrow to open.`}
        aria-pressed={selected}
        data-selected={selected}
        disabled={controlsBusy}
        class={classes.directoryButton}
        onClick={onToggle}
        onDblClick={onOpen}
        onKeyDown={handleKeyDown}
      >
        <Icon name="folder" aria-hidden="true" />
        <span title={directory.name}>{directory.name}</span>
        <span aria-hidden="true" class={classes.checkmark}>
          {If(selected, () => (
            <Icon name="checkmark" aria-hidden="true" />
          ))}
        </span>
      </button>
    </li>
  );
}
