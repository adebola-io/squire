import { Cell, If } from "retend";

import { MainContent } from "@/components/MainContent/MainContent";
import { Onboarding } from "@/components/Onboarding/Onboarding";
import { ImageZoomProvider } from "@/components/ui/ImageZoom/ImageZoom";
import { NotificationListener } from "@/components/ui/NotificationListener";
import { Sidebar } from "@/components/ui/Sidebar/Sidebar";
import { SidebarToggle } from "@/components/ui/Sidebar/SidebarToggle";
import { ChatSearch } from "@/components/views/Chat/ChatSearchModal";
import { ConversationDeleteModal } from "@/components/views/Chat/ConversationDeleteModal";
import { getOnboardingStatus } from "@/platform/desktopClient";
import { AccountProvider } from "@/scopes/AccountScope";
import { ActivityProvider } from "@/scopes/ActivityScope";
import { BrowserPresenceProvider } from "@/scopes/BrowserPresenceScope";
import { ChatProvider } from "@/scopes/ChatScope";
import { ColorSchemeProvider } from "@/scopes/ColorSchemeScope";
import { DesktopEventsProvider } from "@/scopes/DesktopEventsScope";
import { DevicesProvider } from "@/scopes/DevicesScope";
import { LayoutProvider, sidebarWidthCss, useLayout } from "@/scopes/LayoutScope";
import { PluginStateProvider } from "@/scopes/PluginScope";
import { UpdateProvider } from "@/scopes/UpdateScope";

import classes from "./App.module.css";

function AppFrame() {
  const { sidebarWidth } = useLayout();
  // Inherit the shared CSS default until the user resizes the sidebar.
  const width = Cell.derived(() => {
    const dragged = sidebarWidth.get();
    return dragged === null ? "inherit" : sidebarWidthCss(dragged);
  });
  return (
    <div class={classes.app} style={{ "--squire-sidebar-width": width }}>
      <Sidebar />
      <SidebarToggle />
      <MainContent />
    </div>
  );
}

/** Shared route layout. Every provider and view below `known` belongs to this window: this
 * computer, in front of the person. */
export function Shell() {
  // Nothing renders until Squire says whether onboarding is pending, so the app never paints
  // and then disappears under the welcome screen. A failed check shows the app.
  const onboarding = Cell.derivedAsync(async () => {
    try {
      return (await getOnboardingStatus()).pending;
    } catch {
      return false;
    }
  });
  const known = Cell.derivedAsync(async (get) => {
    await get(onboarding);
    return true;
  });
  return (
    <ColorSchemeProvider>
      <LayoutProvider>
        {If(known, () => (
          <DesktopEventsProvider>
            <BrowserPresenceProvider>
              <AccountProvider>
                <UpdateProvider>
                  <DevicesProvider>
                    <PluginStateProvider>
                      <ActivityProvider>
                        <ChatProvider>
                          <ImageZoomProvider>
                            <NotificationListener />
                            <AppFrame />
                            <ChatSearch />
                            <ConversationDeleteModal />
                            {If(onboarding, () => (
                              <Onboarding />
                            ))}
                          </ImageZoomProvider>
                        </ChatProvider>
                      </ActivityProvider>
                    </PluginStateProvider>
                  </DevicesProvider>
                </UpdateProvider>
              </AccountProvider>
            </BrowserPresenceProvider>
          </DesktopEventsProvider>
        ))}
      </LayoutProvider>
    </ColorSchemeProvider>
  );
}
