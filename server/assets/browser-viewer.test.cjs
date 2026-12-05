"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { BrowserViewer } = require("./browser-viewer.cjs");

test("closing a viewer tab closes the actual browser page", async () => {
  const calls = [];
  const record = {
    tab: "tab-test",
    scopes: new Set(["conversation:63"]),
    page: {
      close: async () => {
        calls.push("page.close");
      },
    },
  };
  const registry = {
    resolve: (tab) => {
      assert.equal(tab, record.tab);
      return record;
    },
    run: async (tab, action) => {
      assert.equal(tab, record.tab);
      return action(record);
    },
  };
  const viewer = new BrowserViewer(registry, () => {});
  try {
    await viewer.request({ action: "close", scope: "conversation:63", tab: record.tab });
    assert.deepEqual(calls, ["page.close"]);
    assert.equal(record.scopes.has("conversation:63"), true, "closing is not detaching");
  } finally {
    await viewer.shutdown();
  }
});

test("only an attached conversation can close a browser tab", async () => {
  let closed = false;
  const record = {
    tab: "tab-test",
    scopes: new Set(["conversation:63"]),
    page: {
      close: async () => {
        closed = true;
      },
    },
  };
  const viewer = new BrowserViewer(
    {
      resolve: () => record,
      run: async (_, action) => action(record),
    },
    () => {},
  );
  try {
    await assert.rejects(
      viewer.request({ action: "close", scope: "conversation:64", tab: record.tab }),
      /not attached/,
    );
    assert.equal(closed, false);
  } finally {
    await viewer.shutdown();
  }
});

test("multiple viewers share one per-tab frame event, without a viewer list or replay", async () => {
  const { BrowserViewer } = require("./browser-viewer.cjs");
  // The media channel is the frame boundary: one record per tab, no viewer list.
  const events = [];
  const media = {
    publish: (tab, frame) => events.push({ event: "media_frame", tab, ...frame }),
    invalidate() {},
    cancel() {},
  };
  const record = {
    tab: "tab-shared",
    scopes: new Set(["conversation:63"]),
    page: {},
    context: { headless: true, runtime: { touch() {} } },
  };
  const registry = {
    resolve: () => record,
    live: new Map([[record.tab, record]]),
  };
  const viewer = new BrowserViewer(registry, () => {}, media);
  let captures = 0;
  viewer.startCapture = async (current) => {
    captures++;
    viewer.captures.set(current.tab, { close: async () => {}, snapshot: () => ({}) });
  };
  try {
    for (const id of ["a", "b"]) {
      await viewer.request({
        action: "start",
        scope: "conversation:63",
        tab: record.tab,
        viewer: id,
      });
    }
    assert.equal(captures, 1, "both viewers share a single underlying CDP capture");
    viewer.publish(record, {
      captureEpoch: 1,
      geometryEpoch: 1,
      seq: 1,
      codec: "jpeg",
      cssWidth: 1280,
      cssHeight: 720,
      pixelWidth: 1280,
      pixelHeight: 720,
      bytes: Buffer.from("fake"),
    });
    assert.equal(events.length, 1);
    assert.equal(events[0].event, "media_frame");
    assert.equal(events[0].tab, record.tab);
    assert.equal("viewers" in events[0], false);
    await viewer.request({ action: "stop", viewer: "a" });
    assert.equal(viewer.isViewing(record.tab), true);
    await viewer.request({ action: "stop", viewer: "b" });
    assert.equal(viewer.isViewing(record.tab), false);
  } finally {
    await viewer.shutdown();
  }
});

test("Node is the sole viewer-cap authority", async () => {
  const record = {
    tab: "tab-cap",
    scopes: new Set(["conversation:63"]),
    page: {},
    context: { runtime: { touch() {} } },
  };
  const registry = { resolve: () => record, live: new Map([[record.tab, record]]) };
  const viewer = new BrowserViewer(registry, () => {}, {
    publish() {},
    invalidate() {},
    cancel() {},
  });
  viewer.startCapture = async (current) => {
    viewer.captures.set(current.tab, { close: async () => {}, snapshot: () => ({}) });
  };
  try {
    for (let i = 0; i < 16; i++) {
      await viewer.request({
        action: "start",
        tab: record.tab,
        scope: "conversation:63",
        viewer: "v" + i,
      });
    }
    await assert.rejects(
      viewer.request({
        action: "start",
        tab: record.tab,
        scope: "conversation:63",
        viewer: "overflow",
      }),
      (error) => error.code === "too_many_browser_viewers",
      "the capacity limit must use a stable error code, independent of its text",
    );
  } finally {
    await viewer.shutdown();
  }
});

test("listing with all returns every owned tab with its scopes and working flag", async () => {
  const makeRecord = (tab, scopes, working) => ({
    tab,
    scopes: new Set(scopes),
    working,
    private: false,
    opener: undefined,
    page: {
      title: async () => `Title ${tab}`,
      url: () => `https://example.com/${tab}`,
      viewportSize: () => ({ width: 1280, height: 720 }),
    },
    context: { headless: true, runtime: { viewport: () => ({ width: 1280, height: 720 }) } },
  });
  const ownedA = makeRecord("tab-a", ["conversation:1", "thread:abcdef012345"], true);
  const ownedB = makeRecord("tab-b", ["conversation:2"], false);
  const orphan = makeRecord("tab-orphan", [], false);
  const viewer = new BrowserViewer({ list: () => [ownedA, ownedB, orphan] }, () => {});
  viewer.knownFavicon = () => null;
  try {
    const shared = await viewer.request({ action: "list", all: true });
    assert.deepEqual(
      shared.tabs.map((tab) => ({ tab: tab.tab, scopes: tab.scopes, working: tab.working })),
      [
        { tab: "tab-a", scopes: ["conversation:1", "thread:abcdef012345"], working: true },
        { tab: "tab-b", scopes: ["conversation:2"], working: false },
      ],
    );
    const scoped = await viewer.request({ action: "list", scope: "conversation:2" });
    assert.equal(scoped.tabs.length, 1);
    assert.equal(scoped.tabs[0].tab, "tab-b");
    assert.equal("scopes" in scoped.tabs[0], false);
    assert.equal(scoped.tabs[0].working, false);
  } finally {
    await viewer.shutdown();
  }
});
