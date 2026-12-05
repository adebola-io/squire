import assert from "node:assert/strict";
import { test } from "node:test";

import {
  groupKey,
  groupTabs,
  ownerIcon,
  ownerTitle,
  rowKey,
} from "@/components/browser/browserTabOwners";
import type { BrowserTabOwner, SharedBrowserTab } from "@/platform/browserViewer";

function makeTab(
  tab: string,
  owners: BrowserTabOwner[],
  extra: Partial<SharedBrowserTab> = {},
): SharedBrowserTab {
  return {
    tab,
    title: `Title ${tab}`,
    url: `https://example.com/${tab}`,
    viewport: null,
    defaultViewport: null,
    headless: true,
    private: false,
    owners,
    ...extra,
  };
}

test("groupTabs puts the home scope first and deduplicates shared tabs", () => {
  const home = { kind: "conversation" as const, id: "2" };
  const ownerA: BrowserTabOwner = { kind: "conversation", id: "1", title: "Other chat" };
  const ownerHome: BrowserTabOwner = { kind: "conversation", id: "2", title: "Home chat" };
  const ownerThread: BrowserTabOwner = {
    kind: "thread",
    id: "abcdef012345",
    title: "Agent thread",
    client: "Claude Code",
  };

  const groups = groupTabs(
    [
      makeTab("t1", [ownerA]),
      makeTab("t2", [ownerThread]),
      makeTab("t3", [ownerA, ownerHome]),
      makeTab("t4", [ownerA]),
    ],
    home,
  );

  assert.deepEqual(
    groups.map((group) => ({ key: group.key, tabs: group.tabs.map((tab) => tab.tab) })),
    [
      { key: "conversation:2", tabs: ["t3"] },
      { key: "conversation:1", tabs: ["t1", "t4"] },
      { key: "thread:abcdef012345", tabs: ["t2"] },
    ],
  );
});

test("ownerTitle falls back cleanly for blank titles", () => {
  assert.equal(ownerTitle({ kind: "conversation", id: "1", title: "  " }), "Untitled chat");
  assert.equal(ownerTitle({ kind: "thread", id: "abcdef012345", title: "" }), "Untitled thread");
  assert.equal(ownerTitle({ kind: "thread", id: "abcdef012345", title: "Docs" }), "Docs");
});

test("ownerIcon maps conversation models and thread clients with safe fallbacks", () => {
  assert.equal(ownerIcon({ kind: "conversation", id: "1", title: "Chat" }), "brain");
  assert.equal(
    ownerIcon({
      kind: "conversation",
      id: "1",
      title: "Chat",
      model: { profileId: "p", modelId: "claude-sonnet-4" },
    }),
    "claude",
  );
  assert.equal(
    ownerIcon({ kind: "thread", id: "abcdef012345", title: "Thread", client: "Claude Desktop" }),
    "claude",
  );
  assert.equal(
    ownerIcon({ kind: "thread", id: "abcdef012345", title: "Thread", client: "Custom MCP" }),
    "plugin",
  );
});

test("groupKey and rowKey react to heading and working-state changes", () => {
  const owner: BrowserTabOwner = {
    kind: "thread",
    id: "abcdef012345",
    title: "A",
    client: "Codex",
  };
  const idle = makeTab("t1", [owner], { working: false });
  const busy = makeTab("t1", [owner], { working: true });

  assert.notEqual(rowKey(idle), rowKey(busy));
  assert.notEqual(
    groupKey({ key: "thread:abcdef012345", owner, tabs: [idle] }),
    groupKey({ key: "thread:abcdef012345", owner: { ...owner, title: "B" }, tabs: [idle] }),
  );
});
