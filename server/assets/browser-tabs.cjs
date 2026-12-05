"use strict";
const { randomBytes } = require("node:crypto");

const IDLE_MS = (process.env.SQUIRE_LOW_RAM === "1" ? 5 : 30) * 60 * 1000;
// An agent acts in bursts with pauses to think between steps; a tab reads as
// "working" from its first step until this long after its last one.
const WORKING_GRACE_MS = 6000;
function failure(code) {
  return Object.assign(
    new Error(
      {
        tab_not_found: "Unknown tab; list tabs before continuing.",
        tab_closed: "The tab was closed; list tabs or create another.",
        tab_expired: "The inactive tab expired; create a new tab explicitly.",
        runtime_lost: "The browser runtime ended; list tabs or create a new tab explicitly.",
        browser_capacity_reached: "This context already has 32 tabs; close an unused tab.",
      }[code],
    ),
    { code },
  );
}

// The page WeakMap retains opener identity after closure without retaining pages.
class TabRegistry {
  constructor({
    now = Date.now,
    onEmpty = () => {},
    onEvent = () => {},
    hasViewer = () => false,
    agent = {},
  } = {}) {
    this.now = now;
    this.onEmpty = onEmpty;
    this.onEvent = onEvent;
    this.hasViewer = hasViewer;
    // Tab input arbitration shared with agent operations (plan 033, section 7).
    this.agent = { enter: async () => {}, leave: () => {}, ...agent };
    this.live = new Map();
    this.pages = new WeakMap();
    this.invalid = new Map();
    this.contexts = new Map();
  }
  ensureContext(context, isPrivate) {
    let state = this.contexts.get(context);
    if (!state) {
      state = { tabs: new Set(), active: 0, disposed: false, private: isPrivate === true };
      this.contexts.set(context, state);
    }
    return state;
  }
  register(page, options) {
    const existing = this.pages.get(page);
    const parent = options.opener && this.pages.get(options.opener);
    if (existing) {
      const previousOrigin = existing.origin;
      const previousOpener = existing.opener;
      if (parent) {
        existing.opener = parent.tab;
        existing.origin = parent.origin;
        for (const scope of parent.scopes) this.attachScope(existing, scope);
      } else if (options.origin) existing.origin = options.origin;
      if (existing.origin !== previousOrigin || existing.opener !== previousOpener)
        this.publish(existing);
      return existing.tab;
    }
    const { context } = options;
    const state = this.ensureContext(context, options.private);
    if (state.tabs.size >= 32) {
      page.close().catch(() => {});
      throw failure("browser_capacity_reached");
    }
    const tab = `tab-${randomBytes(16).toString("hex")}`;
    const record = {
      tab,
      page,
      context,
      viewOnly: options.viewOnly === true,
      private: options.private === true,
      origin: parent?.origin ?? options.origin ?? "manual",
      opener: parent?.tab,
      lastActivity: this.now(),
      active: 0,
      // Exclusive agent operations in progress; human discrete input is refused.
      exclusive: 0,
      // True while an agent is acting in this tab, through WORKING_GRACE_MS.
      working: false,
      workingTimer: undefined,
      scopes: new Set(parent?.scopes ?? []),
      tail: Promise.resolve(),
    };
    this.live.set(tab, record);
    this.pages.set(page, record);
    state.tabs.add(tab);
    // Navigation changes URL/title without creating a new tab. Coalesce the
    // main-frame and DOM-ready notifications into one metadata invalidation.
    let metadataTimer;
    const metadataChanged = () => {
      clearTimeout(metadataTimer);
      metadataTimer = setTimeout(() => {
        if (this.live.has(tab))
          this.onEvent({ event: "tab_updated", tab, scopes: [...record.scopes] });
      }, 100).unref();
    };
    page.on("framenavigated", (frame) => {
      if (frame === page.mainFrame()) metadataChanged();
    });
    page.on("domcontentloaded", metadataChanged);
    page.once("close", () => {
      clearTimeout(metadataTimer);
      this.remove(record, "tab_closed");
    });
    this.publish(record);
    return tab;
  }
  publish(record) {
    this.onEvent({
      event: "tab_registered",
      tab: record.tab,
      scopes: [...record.scopes],
      context: record.context,
      private: record.private,
      origin: record.origin,
      opener: record.opener,
      lastActivity: record.lastActivity,
    });
  }
  attachScope(record, scope) {
    if (!scope || record.scopes.has(scope)) return;
    record.scopes.add(scope);
    this.onEvent({ event: "tab_scope_attached", tab: record.tab, scopes: [scope] });
  }
  /** Revokes one audience from every tab, e.g. after its conversation or
   * thread was deleted. Rust terminates affected viewer leases immediately. */
  removeScope(scope) {
    for (const record of this.live.values()) {
      if (!record.scopes.delete(scope)) continue;
      this.onEvent({ event: "tab_scope_removed", tab: record.tab, scopes: [scope] });
    }
  }
  refreshMetadata(record) {
    if (!this.live.has(record.tab)) return;
    this.onEvent({ event: "tab_updated", tab: record.tab, scopes: [...record.scopes] });
  }
  list() {
    return [...this.live.values()];
  }
  listForAgent() {
    return this.list().filter((record) => !record.viewOnly);
  }
  resolveForAgent(tab) {
    const record = this.resolve(tab);
    if (record.viewOnly) throw failure("tab_not_found");
    return record;
  }
  runForAgent(tab, operation) {
    this.resolveForAgent(tab);
    // Arbitration enters here, inside the existing tab operation lease, so it
    // never re-acquires the same tab promise chain. Entry releases held human
    // buttons/modifiers before the agent acts; a drag cannot starve the agent.
    return this.run(tab, async (record) => {
      if (record.viewOnly) throw failure("tab_not_found");
      record.exclusive++;
      this.markWorking(record);
      try {
        await this.agent.enter(record);
        return await operation(record);
      } finally {
        record.exclusive--;
        this.agent.leave(record);
        if (record.exclusive === 0 && this.live.has(record.tab)) this.settleWorking(record);
      }
    });
  }
  markWorking(record) {
    clearTimeout(record.workingTimer);
    record.workingTimer = undefined;
    if (record.working) return;
    record.working = true;
    this.refreshMetadata(record);
  }
  settleWorking(record) {
    clearTimeout(record.workingTimer);
    record.workingTimer = setTimeout(() => {
      record.workingTimer = undefined;
      if (record.exclusive > 0 || !record.working) return;
      record.working = false;
      this.refreshMetadata(record);
    }, WORKING_GRACE_MS);
    record.workingTimer.unref?.();
  }
  resolve(tab) {
    const record = this.live.get(tab);
    if (!record) throw failure(this.invalid.get(tab) ?? "tab_not_found");
    return record;
  }
  remove(record, code) {
    if (!this.live.delete(record.tab)) return;
    clearTimeout(record.workingTimer);
    record.workingTimer = undefined;
    this.invalid.set(record.tab, code);
    if (this.invalid.size > 4096) this.invalid.delete(this.invalid.keys().next().value);
    this.contexts.get(record.context)?.tabs.delete(record.tab);
    this.onEvent({
      event: "tab_invalidated",
      tab: record.tab,
      scopes: [...record.scopes],
      context: record.context,
      code,
    });
    this.disposeIfEmpty(record.context);
  }
  disposeIfEmpty(context) {
    const state = this.contexts.get(context);
    if (!state || state.disposed || !state.private || state.tabs.size || state.active) return;
    state.disposed = true;
    this.contexts.delete(context);
    return this.onEmpty(context);
  }
  async protectContext(context, operation) {
    const state = this.ensureContext(context, context.private);
    state.active++;
    try {
      return await operation();
    } finally {
      state.active--;
      await this.disposeIfEmpty(context);
    }
  }
  async protect(tab, operation) {
    const record = this.resolve(tab);
    const state = this.contexts.get(record.context);
    state.active++;
    record.active++;
    record.lastActivity = this.now();
    try {
      return await operation(record);
    } finally {
      record.active--;
      state.active--;
      record.lastActivity = this.now();
      await this.disposeIfEmpty(record.context);
    }
  }
  run(tab, operation) {
    return this.protect(tab, (record) => {
      const task = record.tail
        .catch(() => {})
        .then(() => {
          this.resolve(tab);
          return operation(record);
        });
      record.tail = task.catch(() => {});
      return task;
    });
  }
  async expire() {
    for (const record of this.live.values()) {
      if (
        record.origin !== "agent" ||
        record.active ||
        this.hasViewer(record.tab) ||
        this.now() - record.lastActivity < IDLE_MS
      )
        continue;
      this.remove(record, "tab_expired");
      await record.page.close().catch(() => {});
    }
  }
  invalidateContext(context) {
    const state = this.contexts.get(context);
    for (const record of this.live.values()) {
      if (record.context === context) this.remove(record, "runtime_lost");
    }
    if (!state?.private) this.contexts.delete(context);
    else this.disposeIfEmpty(context);
  }
}
module.exports = { TabRegistry };
