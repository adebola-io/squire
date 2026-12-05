import { isIconName, knownClient, type IconName } from "squire-ui";

import { modelIcon } from "@/components/views/Chat/modelIcon";
import {
  tabKey,
  tabOwner,
  type BrowserScope,
  type BrowserTabOwner,
  type SharedBrowserTab,
} from "@/platform/browserViewer";

/** One heading of the Tabs list: a conversation or thread and the tabs it controls. */
export interface BrowserTabGroup {
  key: string;
  owner: BrowserTabOwner;
  tabs: SharedBrowserTab[];
}

/** Monochrome marks for the clients Squire knows; any other client gets the generic one. */
const CLIENT_MARKS: Record<string, string> = {
  Claude: "claude",
  ChatGPT: "openai",
  Gemini: "gemini",
  Grok: "xai",
  Zai: "zai",
};

function mark(name: string | undefined, fallback: IconName): IconName {
  return name !== undefined && isIconName(name) ? name : fallback;
}

/** A chat shows its current model's family; an agent thread shows its client. */
export function ownerIcon(owner: BrowserTabOwner): IconName {
  if (owner.kind === "conversation") {
    const model = owner.model?.modelId ?? "";
    return model === "" ? mark("chat", "brain") : modelIcon(model);
  }
  return mark(CLIENT_MARKS[knownClient(owner.client ?? "") ?? ""], "plugin");
}

/** External agents are named by their thread's title, never by their client. */
export function ownerTitle(owner: BrowserTabOwner) {
  if (owner.title.trim() !== "") return owner.title;
  return owner.kind === "conversation" ? "Untitled chat" : "Untitled thread";
}

export function ownerKey(owner: BrowserScope) {
  return owner.kind + ":" + owner.id;
}

/** Redraws a heading when what it shows changes. */
export function groupKey(group: BrowserTabGroup) {
  const { owner } = group;
  return [group.key, owner.title, owner.model?.modelId ?? "", owner.client ?? ""].join("|");
}

/** Redraws a row when its page or its agent activity changes. */
export function rowKey(tab: SharedBrowserTab) {
  return tabKey(tab) + (tab.working ? "|working" : "");
}

/** Groups tabs under the owner each is reached through, the browser's own scope first and the
 * rest in the order their first tab appears. A tab shared by several owners is listed once. */
export function groupTabs(tabs: SharedBrowserTab[], home: BrowserScope): BrowserTabGroup[] {
  const homeKey = ownerKey(home);
  const groups: BrowserTabGroup[] = [];
  for (const tab of tabs) {
    const owner = tabOwner(tab, home);
    const key = ownerKey(owner);
    const group = groups.find((item) => item.key === key);
    if (group) group.tabs.push(tab);
    else groups.push({ key, owner, tabs: [tab] });
  }
  const first = groups.findIndex((group) => group.key === homeKey);
  if (first > 0) groups.unshift(...groups.splice(first, 1));
  return groups;
}
