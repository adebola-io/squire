"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");

const ESC = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
const escape = (value) => String(value).replace(/[&<>"']/g, (ch) => ESC[ch]);

// This origin is fulfilled entirely by Playwright; it never reaches a server.
// The unguessable path and frame check keep control URLs private to this page.
class SignInHandoff {
  constructor(page, opts) {
    Object.assign(this, opts, {
      page,
      url: `https://squire.invalid/${crypto.randomBytes(24).toString("hex")}`,
      state: "ready",
      generation: 0,
    });
  }

  html() {
    const hostname = new URL(this.loginUrl).hostname;
    const states = {
      ready: [`Sign in to ${this.plugin}`, null],
      loading: [`Opening ${this.plugin} sign-in`, null],
      failed: [
        `Couldn’t open ${this.plugin} sign-in`,
        `Couldn’t reach ${hostname}. Your request is still active, so check your connection and try again.`,
      ],
      signed_in: [
        `Signed in to ${this.plugin}`,
        "Squire is continuing your request. You can close this window.",
      ],
      expired: [
        `${this.plugin} sign-in expired`,
        "Return to the conversation that made this request and try again.",
      ],
      cancelled: ["Sign-in cancelled", "The request was cancelled. You can close this window."],
    };
    const [title, description] = states[this.state] ?? states.ready;
    const ready = this.state === "ready";
    const loading = this.state === "loading";
    const failed = this.state === "failed";
    const terminal = ["signed_in", "expired", "cancelled"].includes(this.state);
    const form = (action, label, primary) =>
      `<form method="post" action="${this.url}/${action}"><button type="submit" class="${primary ? "primary" : "secondary"}">${label}</button></form>`;
    const controls = [
      ...(ready || failed
        ? [form("continue", ready ? "Continue to login" : "Try again", true)]
        : []),
      ...(ready || failed || loading ? [form("cancel", "Cancel", false)] : []),
      ...(terminal ? [form("close", "Close window", true)] : []),
    ];
    const actions = controls.length
      ? `<div class="actions${loading || terminal ? " full" : ""}">${controls.join("")}</div>`
      : "";
    const details =
      ready || loading
        ? `<dl>${ready ? `<div><dt>Requested action</dt><dd>${escape(this.action)}</dd></div>` : ""}<div><dt>Sign-in page</dt><dd>${escape(hostname)}</dd></div></dl>`
        : `<p class="description">${escape(description)}</p>`;
    const mark = this.pluginIcon
      ? `<img class="plugin-mark" alt="" src="${escape(this.pluginIcon)}">`
      : "";

    return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="dark">
<title>${escape(title)} · Squire</title>
<style>
@font-face { font-family: "Geist"; src: url("${this.url}/geist-sans.woff2") format("woff2"); font-style: normal; font-weight: 100 900; font-display: swap; }
:root { color-scheme: dark; --background: #151515; --foreground: #f5f5f5; --muted: #b5b5b5; --line: #454444; }
* { box-sizing: border-box; }
html, body { min-height: 100%; margin: 0; }
body { background: var(--background); color: var(--foreground); font: 400 14px/1.5 "Geist", Arial, sans-serif; }
header { display: flex; align-items: center; gap: 8px; block-size: 64px; padding-inline: 24px; font-size: 16px; }
.brand-mark { inline-size: 20px; block-size: 20px; object-fit: contain; }
main { inline-size: min(416px, calc(100% - 32px)); margin: 104px auto 40px; }
.heading { display: flex; align-items: center; gap: 16px; min-block-size: 32px; margin-block-end: 24px; }
.plugin-mark { inline-size: 32px; block-size: 32px; flex: 0 0 32px; object-fit: contain; }
h1 { margin: 0; font-weight: 600; font-size: 22px; line-height: 1.3; letter-spacing: -0.22px; overflow-wrap: anywhere; }
dl { display: grid; gap: 8px; margin: 0; }
dl > div { display: grid; grid-template-columns: 150px minmax(0,1fr); min-block-size: 24px; }
dt, dd { margin: 0; font-size: 14px; line-height: 24px; }
dt { color: var(--muted); }
dd { overflow-wrap: anywhere; }
.description { margin: 0; color: var(--muted); font-size: 16px; line-height: 1.65; overflow-wrap: anywhere; }
.actions { display: flex; flex-wrap: wrap; gap: 8px; margin-block-start: 24px; }
.actions form { margin: 0; }
.actions.full form { flex: 1; }
button { min-block-size: 48px; padding: 0 24px; border: 1px solid var(--line); border-radius: 8px; background: transparent; color: var(--foreground); font: inherit; font-size: 16px; line-height: 1; white-space: nowrap; cursor: pointer; }
.actions.full button { inline-size: 100%; }
button.primary { border-color: #f5f5f5; background: #f5f5f5; color: #151515; }
button:hover { filter: brightness(0.9); }
button:focus-visible { outline: 2px solid var(--foreground); outline-offset: 3px; }
.note { margin: 16px 0 0; color: var(--muted); font-size: 12px; line-height: 1.65; }
@media (max-width: 440px) { header { padding-inline: 16px; } main { margin-block-start: min(104px, 12dvh); } dl > div { grid-template-columns: minmax(0,1fr); gap: 0; } }
</style>
</head>
<body>
<header><img class="brand-mark" src="${this.url}/squire-mark.svg" alt=""><span>Squire</span></header>
<main>
  <div class="heading">${mark}<h1>${escape(title)}</h1></div>
  ${details}
  ${actions}
  ${ready ? '<p class="note">Squire continues once you sign in and never sees your password.</p>' : ""}
</main>
</body>
</html>`;
  }

  async fulfill(route) {
    await route.fulfill({
      status: 200,
      contentType: "text/html; charset=utf-8",
      headers: {
        "cache-control": "no-store",
        "content-security-policy":
          "default-src 'none'; form-action 'self'; base-uri 'none'; style-src 'unsafe-inline'; img-src 'self' data:; font-src 'self'",
      },
      body: this.html(),
    });
  }

  async start() {
    // Load the same fonts and brand mark used by Squire's own UI. No web
    // requests are made for assets and third-party login sites see no scripts.
    for (const [file, contentType] of [
      ["squire-mark.svg", "image/svg+xml"],
      ["geist-sans.woff2", "font/woff2"],
    ]) {
      await this.page.route(`${this.url}/${file}`, async (route) => {
        if (route.request().method() !== "GET") return route.abort("blockedbyclient");
        await route.fulfill({
          status: 200,
          contentType,
          headers: { "cache-control": "no-store", "x-content-type-options": "nosniff" },
          body: fs.readFileSync(path.join(__dirname, file)),
        });
      });
    }
    await this.page.route(this.url, (route) => this.fulfill(route));
    const submit = (action) => async (route) => {
      const request = route.request();
      let valid = request.method() === "POST" && request.isNavigationRequest();
      try {
        valid &&= request.frame() === this.page.mainFrame();
        const permitted = [this.url, `${this.url}/continue`];
        if (action === "close") permitted.push(`${this.url}/cancel`);
        valid &&= permitted.includes(request.frame().url());
      } catch {
        valid = false;
      }
      if (!valid) return route.abort("blockedbyclient");
      if (action === "close" && ["signed_in", "expired", "cancelled"].includes(this.state)) {
        await this.fulfill(route);
        setImmediate(() => void this.page.close().catch(() => {}));
      } else if (action === "cancel" && ["ready", "loading", "failed"].includes(this.state)) {
        this.generation++;
        this.state = "cancelled";
        await this.fulfill(route);
        this.onCancelled?.();
      } else if (action === "continue" && ["ready", "failed"].includes(this.state)) {
        const generation = ++this.generation;
        this.state = "loading";
        await this.fulfill(route);
        void this.openLogin(generation);
      } else {
        await route.abort("blockedbyclient");
      }
    };
    for (const action of ["cancel", "continue", "close"])
      await this.page.route(`${this.url}/${action}`, submit(action));
    await this.show();
  }

  async show() {
    await this.page.goto(this.url, { waitUntil: "domcontentloaded", timeout: 10_000 });
  }

  async openLogin(generation) {
    try {
      // Let the local POST navigation commit before navigating to the site.
      await this.page.waitForURL(this.url + "/continue", {
        waitUntil: "domcontentloaded",
        timeout: 10_000,
      });
      // Ensure the handoff is visible long enough to receive a Cancel
      // before a slow login navigation takes ownership of the page.
      await new Promise((resolve) => setTimeout(resolve, 250));
      if (generation !== this.generation) return;
      const response = await this.page.goto(this.loginUrl, {
        waitUntil: "domcontentloaded",
        timeout: 30_000,
      });
      if (generation !== this.generation) {
        if (this.state === "cancelled") await this.show().catch(() => {});
        return;
      }
      if (response && response.status() >= 400) throw new Error("HTTP " + response.status());
      this.state = "login";
    } catch {
      if (generation !== this.generation || this.page.isClosed()) {
        if (
          this.state === "cancelled" &&
          !this.page.isClosed() &&
          this.page.url() !== this.url + "/cancel"
        ) {
          await this.show().catch(() => {});
        }
        return;
      }
      this.state = "failed";
      await this.show().catch(() => {});
    }
  }

  async finish(state) {
    if (!["signed_in", "expired"].includes(state)) throw new Error("Invalid sign-in state");
    this.generation++;
    this.state = state;
    await this.show();
  }
}

module.exports = { SignInHandoff };
