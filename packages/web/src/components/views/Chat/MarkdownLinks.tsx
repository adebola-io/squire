import { Cell } from "retend";
import type { JSX } from "retend/jsx-runtime";

import { openLocalPath } from "@/platform/desktopClient";
import { LOCAL_DEVICE } from "@/platform/deviceScope";
import { errorMessage } from "@/utils/misc";

import { CopyButton } from "./CopyButton";

interface LocalFileLinkProps {
  path: string;
  href?: string;
  class?: string;
  initialTitle?: string;
  children: JSX.Children;
}

/** Local file link that asks the desktop server to open or reveal the target path. */
export function LocalFileLink(props: LocalFileLinkProps) {
  const { path, href, class: className, initialTitle, children } = props;
  const openError = Cell.source(false);
  const title = Cell.source<string | undefined>(initialTitle);

  const open = (event: MouseEvent) => {
    if (event.type === "auxclick" && event.button !== 1) return;
    event.preventDefault();
    openError.set(false);
    openLocalPath(LOCAL_DEVICE, path).then(
      (result) => {
        title.set(
          result.action === "revealed"
            ? `Shown in its folder, not run: ${result.path}`
            : result.path,
        );
      },
      (error: unknown) => {
        Cell.batch(() => {
          openError.set(true);
          title.set(`Couldn't open ${path}: ${errorMessage(error)}`);
        });
      },
    );
  };

  return (
    <a
      href={href}
      data-local-path={path}
      data-open-error={openError}
      title={title}
      class={className}
      onClick={open}
      onAuxClick={open}
    >
      {children}
    </a>
  );
}

interface RemoteFilePathProps {
  path: string;
  title: Cell<string>;
  children: JSX.Children;
}

/** File path belonging to another computer, shown with its computer name and a copy action. */
export function RemoteFilePath(props: RemoteFilePathProps) {
  const { path, title, children } = props;
  return (
    <span data-remote-path={path} title={title} class="chat-remote-path">
      {children}
      <CopyButton label="Copy path" class="chat-remote-path-copy" text={() => path} />
    </span>
  );
}
