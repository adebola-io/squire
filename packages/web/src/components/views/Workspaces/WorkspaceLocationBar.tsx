import { For, If } from "retend";
import { Icon, SearchInput } from "squire-ui";

import type { WorkspaceFileExplorer } from "./WorkspaceFileExplorerModal";

import classes from "./WorkspaceFileExplorerModal.module.css";

interface WorkspaceLocationBarProps {
  modal: WorkspaceFileExplorer;
}

/** Drives, the filter-or-path field and the breadcrumbs above the folder list. */
export function WorkspaceLocationBar(props: WorkspaceLocationBarProps) {
  const { modal } = props;
  // The server opens the home folder when no path is given, so this works
  // even when the last listing failed and its home path is unknown.
  const goHome = () => {
    modal.openDirectory();
  };

  return (
    <>
      <div class={classes.toolbar}>
        {If(modal.hasDrives, () => (
          <div role="group" aria-label="Drives" class={classes.drives}>
            {For(modal.drives, (drive) => (
              <button
                type="button"
                title={drive.path}
                aria-label={`Open drive ${drive.name}`}
                aria-pressed={String(drive.current)}
                disabled={modal.controlsBusy}
                class={classes.driveButton}
                onClick={() => {
                  modal.openDirectory(drive.path);
                }}
              >
                {drive.name}
              </button>
            ))}
          </div>
        ))}
        <SearchInput
          model={modal.query}
          placeholder="Filter folders, or type a full path and press Enter"
          label="Filter folders or open a path"
          class={classes.pathField}
          onSearch={modal.submitQuery}
        />
      </div>
      {If(modal.pathError, (message) => (
        <p role="alert" title={message} class={classes.pathError}>
          {message}
        </p>
      ))}

      <nav aria-label="Current folder" class={classes.breadcrumbs}>
        <button
          type="button"
          title="Home"
          aria-label="Go to home folder"
          disabled={modal.controlsBusy}
          class={classes.rootButton}
          onClick={goHome}
        >
          <Icon name="home" aria-hidden="true" />
        </button>
        {If(modal.parentPath, (parent) => (
          <button
            type="button"
            title={parent}
            aria-label="Go up one folder"
            disabled={modal.controlsBusy}
            class={[classes.rootButton, classes.upButton]}
            onClick={() => {
              modal.openDirectory(parent);
            }}
          >
            <Icon name="arrow" aria-hidden="true" />
          </button>
        ))}
        {For(modal.breadcrumbs, (breadcrumb) => (
          <>
            <Icon name="caret" aria-hidden="true" class={classes.breadcrumbSeparator} />
            <button
              type="button"
              title={breadcrumb.path}
              disabled={modal.controlsBusy}
              class={classes.breadcrumbButton}
              onClick={() => {
                modal.openDirectory(breadcrumb.path);
              }}
            >
              {breadcrumb.name}
            </button>
          </>
        ))}
      </nav>
    </>
  );
}
