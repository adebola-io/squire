"use strict";
const { termuxPrefix } = require("./browser-platform.cjs");
const fs = require("node:fs");
const { execFileSync, spawn } = require("node:child_process");

let managedXvfb = null;
let managedDisplay = null;
let xvfbInstallAttempted = false;
let xvfbPrepareTask = null;
let cleanupRegistered = false;
let graphicalAvailable;

function resetManagedXvfb() {
  managedXvfb = null;
  if (process.env.DISPLAY === managedDisplay) delete process.env.DISPLAY;
  managedDisplay = null;
  graphicalAvailable = undefined;
}

function runAsync(
  cmd,
  args,
  { env = process.env, timeoutMs = 90_000, captureStdout = false } = {},
) {
  return new Promise((resolve) => {
    let settled = false;
    let stdout = "";
    let stderr = "";
    let child;
    try {
      child = spawn(cmd, args, {
        env,
        stdio: ["ignore", captureStdout ? "pipe" : "ignore", "pipe"],
      });
    } catch (error) {
      return resolve({ status: -1, stdout: "", stderr: String(error?.message ?? error) });
    }
    const done = (status, err = stderr) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ status, stdout, stderr: err });
    };
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {}
      done(-1, stderr || "timeout");
    }, timeoutMs);
    if (captureStdout)
      child.stdout?.on("data", (c) => {
        if (stdout.length < 4096) stdout += c.toString("utf8");
      });
    child.stderr?.on("data", (c) => {
      if (stderr.length < 4096) stderr += c.toString("utf8");
    });
    child.on("error", (error) => done(-1, String(error?.message ?? error)));
    child.on("close", (code) => done(code ?? -1));
  });
}

async function findExecutableAsync(name) {
  const res = await runAsync("which", [name], { timeoutMs: 2000, captureStdout: true });
  return res.status === 0 ? res.stdout.trim() : "";
}

async function canRunPrivilegedAsync() {
  if (typeof process.getuid === "function" && process.getuid() === 0) {
    return { ok: true, useSudo: false };
  }
  const sudo = await findExecutableAsync("sudo");
  if (!sudo) return { ok: false, useSudo: false };
  // Non-interactive check only (-n): never block waiting for a password prompt.
  const check = await runAsync(sudo, ["-n", "true"], { timeoutMs: 3000 });
  return { ok: check.status === 0, useSudo: true };
}

/** Attempt a one-time, non-blocking, non-interactive install of `xvfb` on headless
 * Linux machines (e.g. cloud VMs running as root or with passwordless sudo).
 * Never blocks the Node event loop and never hangs on interactive prompts. */
async function tryAutoInstallXvfbAsync() {
  if (xvfbInstallAttempted) return "";
  xvfbInstallAttempted = true;
  if (process.env.SQUIRE_AUTO_INSTALL_XVFB === "0") return "";

  const priv = await canRunPrivilegedAsync();
  const candidates = [
    {
      mgr: "apt-get",
      steps: [
        ["apt-get", "update", "-qq"],
        ["apt-get", "install", "-y", "-qq", "--no-install-recommends", "xvfb"],
      ],
      env: { DEBIAN_FRONTEND: "noninteractive" },
      hint: "sudo apt-get update && sudo apt-get install -y xvfb",
    },
    {
      mgr: "dnf",
      steps: [["dnf", "install", "-y", "-q", "xorg-x11-server-Xvfb"]],
      hint: "sudo dnf install -y xorg-x11-server-Xvfb",
    },
    {
      mgr: "yum",
      steps: [["yum", "install", "-y", "-q", "xorg-x11-server-Xvfb"]],
      hint: "sudo yum install -y xorg-x11-server-Xvfb",
    },
    {
      mgr: "apk",
      steps: [["apk", "add", "--no-cache", "xvfb"]],
      hint: "sudo apk add xvfb",
    },
    {
      mgr: "pacman",
      steps: [["pacman", "-Sy", "--noconfirm", "xorg-server-xvfb"]],
      hint: "sudo pacman -Sy xorg-server-xvfb",
    },
    {
      mgr: "zypper",
      steps: [["zypper", "--non-interactive", "install", "-y", "xorg-x11-server-extra"]],
      hint: "sudo zypper install -y xorg-x11-server-extra",
    },
  ];

  let found = null;
  for (const candidate of candidates) {
    if (await findExecutableAsync(candidate.mgr)) {
      found = candidate;
      break;
    }
  }
  if (!found) {
    process.stderr.write(
      "browser: Xvfb is not installed and no supported package manager was found; falling back to headless mode\n",
    );
    return "";
  }
  if (!priv.ok) {
    process.stderr.write(
      `browser: Xvfb is not installed and non-interactive root/sudo is unavailable; install manually with \`${found.hint}\` (falling back to headless mode)\n`,
    );
    return "";
  }

  process.stderr.write(`browser: Xvfb not found; auto-installing via ${found.mgr}...\n`);
  const env = { ...process.env, ...(found.env ?? {}) };
  for (const step of found.steps) {
    const cmd = priv.useSudo ? "sudo" : step[0];
    const args = priv.useSudo ? ["-n", ...step] : step.slice(1);
    const res = await runAsync(cmd, args, { env, timeoutMs: 90_000 });
    if (res.status !== 0) {
      const detail = (res.stderr || `exit ${res.status}`).trim().slice(0, 240);
      process.stderr.write(
        `browser: Xvfb auto-install failed (${detail}); falling back to headless mode\n`,
      );
      return "";
    }
  }

  const bin = await findExecutableAsync("Xvfb");
  if (bin) {
    process.stderr.write(`browser: installed Xvfb at ${bin}\n`);
  }
  return bin;
}

/** Spawns Xvfb using `-displayfd 3` so Xvfb picks a free display number atomically
 * with zero `/tmp/.X*-lock` races and zero synchronous polling. */
function spawnXvfbAsync(bin) {
  return new Promise((resolve) => {
    const screen = process.env.SQUIRE_LOW_RAM === "1" ? "1440x900x24" : "1920x1200x24";
    let child;
    try {
      child = spawn(
        bin,
        ["-displayfd", "3", "-screen", "0", screen, "-ac", "-nolisten", "tcp", "-noreset"],
        { stdio: ["ignore", "ignore", "ignore", "pipe"], detached: false },
      );
    } catch {
      resolve(false);
      return;
    }
    if (!child.pid || !child.stdio[3]) {
      resolve(false);
      return;
    }

    let buf = "";
    let settled = false;
    const finish = (ok, display) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (!ok) {
        try {
          child.kill("SIGKILL");
        } catch {}
        resolve(false);
        return;
      }
      managedXvfb = child;
      managedDisplay = display;
      process.env.DISPLAY = display;
      graphicalAvailable = true;
      child.once("exit", () => {
        if (managedXvfb === child) resetManagedXvfb();
      });
      if (!cleanupRegistered) {
        cleanupRegistered = true;
        process.once("exit", () => {
          if (managedXvfb) {
            try {
              managedXvfb.kill("SIGTERM");
            } catch {}
            managedXvfb = null;
          }
        });
      }
      resolve(true);
    };

    const timer = setTimeout(() => finish(false), 3000);
    child.stdio[3].on("data", (chunk) => {
      buf += chunk.toString("utf8");
      const line = buf.split("\n")[0]?.trim();
      if (line && /^\d+$/.test(line)) {
        finish(true, `:${line}`);
      }
    });
    child.once("error", () => finish(false));
    child.once("exit", () => finish(false));
  });
}

/** Asynchronously ensures a virtual display exists on headless Linux before
 * launching a headed browser. Deduplicated so concurrent launches share one run,
 * and never called from synchronous read-only probes like Settings -> Browser. */
async function ensureLinuxVirtualDisplayAsync() {
  if (process.platform !== "linux" || termuxPrefix) return graphicalHost();
  if (process.env.SQUIRE_BROWSER_HEADLESS === "1" || process.env.SQUIRE_NO_XVFB === "1") {
    return false;
  }
  if (process.env.DISPLAY && (!managedXvfb || managedXvfb.exitCode === null)) {
    graphicalAvailable = true;
    return true;
  }
  if (process.env.WAYLAND_DISPLAY) {
    graphicalAvailable = true;
    return true;
  }
  if (xvfbPrepareTask) return xvfbPrepareTask;
  xvfbPrepareTask = (async () => {
    const bin = (await findExecutableAsync("Xvfb")) || (await tryAutoInstallXvfbAsync());
    if (!bin) return false;
    return spawnXvfbAsync(bin);
  })().finally(() => {
    xvfbPrepareTask = null;
  });
  return xvfbPrepareTask;
}

function probeGraphicalHostSync() {
  if (process.env.SQUIRE_BROWSER_HEADLESS === "1") return false;
  if (process.platform === "darwin" || process.platform === "win32") {
    try {
      if (process.platform === "darwin")
        return fs.statSync("/dev/console").uid === process.getuid();
      // A cold PowerShell start alone can take several seconds; a short limit made
      // Windows report no window at random.
      return (
        execFileSync(
          "powershell.exe",
          ["-NoProfile", "-NonInteractive", "-Command", "[Environment]::UserInteractive"],
          { encoding: "utf8", timeout: 15_000, windowsHide: true },
        )
          .trim()
          .toLowerCase() === "true"
      );
    } catch {
      /* Detection failure leaves native window access unavailable. */
      return false;
    }
  }
  return Boolean(process.env.DISPLAY || (!termuxPrefix && process.env.WAYLAND_DISPLAY));
}

/** Fast, synchronous, side-effect-free check of whether a graphical display is
 * currently available. Never spawns package managers or blocks the event loop. */
function graphicalHost() {
  if (process.platform === "linux" && !termuxPrefix) {
    if (managedXvfb && managedXvfb.exitCode !== null) resetManagedXvfb();
    return probeGraphicalHostSync();
  }
  graphicalAvailable ??= probeGraphicalHostSync();
  return graphicalAvailable;
}

/** Why no browser window can open here, and what would make one possible. */
const NO_WINDOW_MESSAGE = termuxPrefix
  ? "This device has no display for a browser window. In Termux a window needs Termux:X11: install the Termux:X11 app and `pkg install termux-x11-nightly`, run `termux-x11 :0 &`, then start Squire with DISPLAY=:0."
  : "This host has no graphical browser window. On headless Linux, install `xvfb` (`sudo apt install xvfb`) to enable a private virtual display.";

module.exports = { graphicalHost, ensureLinuxVirtualDisplayAsync, NO_WINDOW_MESSAGE };
