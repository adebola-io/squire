"use strict";

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { termuxPrefix } = require("./browser-platform.cjs");

const LOW_RAM = process.env.SQUIRE_LOW_RAM === "1";
const DISK_CACHE_BYTES = (LOW_RAM ? 64 : 512) * 1024 * 1024;

// What Chromium prints when Linux gives it neither user namespaces nor a set-up SUID helper,
// as in locked-down containers such as Codex Cloud.
const SANDBOX_UNAVAILABLE = /no usable sandbox|suid sandbox helper|credentials\.cc/i;
// Set once a sandboxed launch has failed for that reason; later launches skip the sandbox.
let sandboxUnavailable = false;

/**
 * Runs a launch, and when Chromium could not start because this Linux machine has no usable
 * sandbox, runs it once more without one. Callers build their launch options inside `launch`
 * so the retry picks up the change.
 */
async function launchWithSandboxFallback(launch) {
  try {
    return await launch();
  } catch (error) {
    const retry =
      process.platform === "linux" &&
      !termuxPrefix &&
      !sandboxUnavailable &&
      SANDBOX_UNAVAILABLE.test(String(error?.message ?? ""));
    if (!retry) throw error;
    sandboxUnavailable = true;
    process.stderr.write(
      "browser: this machine cannot run Chromium's sandbox (no user namespaces or SUID helper); starting it without one\n",
    );
    return launch();
  }
}

const NSS_FILES = ["cert9.db", "key4.db", "pkcs11.txt"];
let chromiumHome;

/**
 * The home folder Chromium starts with. Chromium on Linux reads trusted certificates added on
 * this machine, such as an intercepting proxy's authority, from ~/.pki/nssdb, and cannot use
 * that store when it cannot write to it. Codex Cloud mounts the home folder read-only and
 * sends HTTPS through such a proxy, so every page failed with ERR_CERT_AUTHORITY_INVALID.
 * There Chromium gets a home inside the writable cache folder Squire set up for the same
 * reason (XDG_CACHE_HOME), holding a copy of the store. Config and data folders keep
 * pointing at the real home, so only the certificate store moves.
 */
function chromiumEnvironment() {
  if (chromiumHome === undefined) chromiumHome = prepareChromiumHome();
  if (!chromiumHome) return undefined;
  const home = os.homedir();
  return {
    ...process.env,
    HOME: chromiumHome,
    XDG_CONFIG_HOME: process.env.XDG_CONFIG_HOME ?? path.join(home, ".config"),
    XDG_DATA_HOME: process.env.XDG_DATA_HOME ?? path.join(home, ".local", "share"),
  };
}

function prepareChromiumHome() {
  const cache = process.env.XDG_CACHE_HOME;
  if (process.platform !== "linux" || termuxPrefix || !cache) return null;
  const source = path.join(os.homedir(), ".pki", "nssdb");
  if (!fs.existsSync(path.join(source, "cert9.db")) || writable(source)) return null;
  const home = path.join(cache, "squire-chromium-home");
  const target = path.join(home, ".pki", "nssdb");
  try {
    fs.mkdirSync(target, { recursive: true, mode: 0o700 });
    for (const name of NSS_FILES) {
      const from = path.join(source, name);
      if (fs.existsSync(from)) fs.copyFileSync(from, path.join(target, name));
    }
    process.stderr.write(
      `browser: ${source} is read-only; Chromium uses a copy of it in ${target}\n`,
    );
    return home;
  } catch (error) {
    process.stderr.write(`browser: could not copy ${source}: ${error?.message ?? error}\n`);
    return null;
  }
}

function writable(directory) {
  try {
    fs.accessSync(directory, fs.constants.W_OK);
    return true;
  } catch {
    return false;
  }
}

function sandboxed() {
  return !termuxPrefix && !sandboxUnavailable;
}

function launchOptions(browser, headless, viewport, downloadsPath, timeout = 20_000) {
  const options = {
    headless,
    // Chromium's sandbox needs kernel features an Android app cannot use, so Termux's
    // Chromium runs without it, as do containers found to lack them (launchWithSandboxFallback).
    chromiumSandbox: sandboxed(),
    acceptDownloads: true,
    downloadsPath,
    timeout,
    // Real Chrome reports navigator.webdriver === false, but Chromium flips it
    // to true for automated sessions, which is the tell most sites key off.
    // This restores the normal value for the real installed browser.
    args: [
      "--disable-blink-features=AutomationControlled",
      // Bounds the page cache, which storage limits do not count (see browser-storage.cjs).
      // Chrome evicts the oldest entries past it.
      `--disk-cache-size=${DISK_CACHE_BYTES}`,
      ...(LOW_RAM
        ? [
            "--renderer-process-limit=2",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--js-flags=--max-old-space-size=256",
          ]
        : []),
    ],
  };
  if (headless) {
    options.viewport = viewport;
    options.deviceScaleFactor = 1;
  } else {
    options.viewport = null;
    options.args.push(`--window-size=${viewport.width},${viewport.height}`);
  }
  const env = chromiumEnvironment();
  if (env) options.env = env;
  if (browser.launchStrategy === "playwright-channel") {
    options.channel = browser.playwrightChannel;
  } else {
    options.executablePath = browser.canonicalPath;
  }
  return options;
}

module.exports = { launchOptions, launchWithSandboxFallback, sandboxed };
