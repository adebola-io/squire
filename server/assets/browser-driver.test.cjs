"use strict";
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const path = require("node:path");

const DRIVER = path.join(__dirname, "browser-driver.cjs");

/** Start a supervisor whose stdin stays open, the way the server holds it. */
function startSupervisor(idleMs) {
  const child = spawn(process.execPath, [DRIVER, "supervisor"], {
    cwd: __dirname,
    env: { ...process.env, SQUIRE_BROWSER_IDLE_EXIT_MS: String(idleMs) },
    stdio: ["pipe", "pipe", "pipe"],
  });
  child.stdout.resume();
  child.stderr.resume();
  return child;
}

test("an idle supervisor leaves instead of lingering with its pipe open", async () => {
  const child = startSupervisor(300);
  const exited = new Promise((resolve) =>
    child.on("exit", (code, signal) => resolve({ code, signal })),
  );
  // Staying up past the idle window would leave the host writing requests nobody reads.
  const result = await Promise.race([
    exited,
    new Promise((resolve) => setTimeout(() => resolve(null), 5000)),
  ]);
  if (result === null) {
    child.kill("SIGKILL");
    assert.fail("supervisor kept running after going idle");
  }
  assert.deepEqual(result, { code: 0, signal: null });
});
