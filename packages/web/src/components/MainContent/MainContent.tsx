import { Cell } from "retend";
import { Outlet, useCurrentRoute } from "retend/router";

import { useLayout } from "@/scopes/LayoutScope";

import classes from "./MainContent.module.css";

/**
 * Render the active route and optional side panel. CSS adjusts the content gutter when the
 * panel opens.
 */
export function MainContent() {
  const route = useCurrentRoute();
  const { rightPanelWidth } = useLayout();
  // Inherit the shared CSS default until the user resizes the panel.
  const panelWidth = Cell.derived(() => {
    const dragged = rightPanelWidth.get();
    return dragged === null ? "inherit" : `${dragged}px`;
  });
  const isChat = Cell.derived(() => {
    const path = route.get().path;
    return (
      path === "/" ||
      path === "/chat" ||
      path.startsWith("/chat/") ||
      path === "/split" ||
      path.startsWith("/split/") ||
      /^\/devices\/[^/]+\/chat(\/|$)/.test(path)
    );
  });

  return (
    <div
      data-chat-page={isChat}
      class={classes.mainContent}
      style={{ "--squire-right-panel-width": panelWidth }}
    >
      <Outlet />
    </div>
  );
}
