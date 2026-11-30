import { Cell, If } from "retend";
import { Icon, Toggle } from "squire-ui";

import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { useWorkspaceState } from "@/scopes/WorkspaceScope";
import type { WorkspaceRoot } from "@/scopes/WorkspaceScope";
import { pathBasename } from "@/utils/misc";

import classes from "./Workspaces.module.css";

export function WorkspaceRow(props: WorkspaceRoot) {
  const { path, enabled, exists } = props;
  const { device, busyPath, toggleRoot, removeRoot, revealRoot } = useWorkspaceState();
  const root: WorkspaceRoot = { path, enabled, exists };
  const rootName = pathBasename(path);
  const actionIsBusy = Cell.derived(() => {
    return busyPath.get() === path;
  });
  // Revealing opens a folder on that computer's own screen, so only this one can do it.
  const here = Cell.derived(() => device.get() === LOCAL_DEVICE);

  return (
    <li data-missing={!exists} aria-busy={actionIsBusy} class={classes.rootRow}>
      <Icon name="folder" aria-hidden="true" class={classes.rootIcon} />
      <div class={classes.rootText}>
        <h2 title={rootName} class={classes.rootName}>
          {rootName}
        </h2>
        <p title={path} class={classes.rootPath}>
          {path}
        </p>
      </div>
      <div class={classes.rootActions}>
        <Toggle
          on={enabled}
          disabled={actionIsBusy}
          title={`Enable ${rootName}`}
          aria-label={`Enable ${rootName}`}
          onChange={() => {
            void toggleRoot(root);
          }}
        />
        {If(here, () => (
          <button
            type="button"
            disabled={actionIsBusy}
            title={`Reveal ${rootName}`}
            aria-label={`Reveal ${rootName}`}
            class={classes.iconButton}
            onClick={() => {
              void revealRoot(root);
            }}
          >
            <Icon name="eye" aria-hidden="true" />
          </button>
        ))}
        <button
          type="button"
          disabled={actionIsBusy}
          title={`Remove ${rootName}`}
          aria-label={`Remove ${rootName}`}
          class={classes.iconButton}
          onClick={() => {
            void removeRoot(root);
          }}
        >
          <Icon name="trash" aria-hidden="true" />
        </button>
      </div>
    </li>
  );
}
