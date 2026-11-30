import { mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const source = resolve(root, "src");
const output = resolve(root, "dist");
// Watch rebuilds keep the directory the dev server may be reading from.
const watching = process.env.SQUIRE_UI_WATCH === "1";

// A clean build starts from an empty directory. A watch rebuild leaves the current output in
// place: deleting it makes every importer of the package fail to resolve until Vite has
// finished writing the bundle back, which floods the dev server with errors.
if (!watching) await rm(output, { recursive: true, force: true });
await mkdir(output, { recursive: true });

// `styles.css` is the package's single stylesheet entry, so it also pulls in the component
// styles that Vite extracts from the CSS modules. Insert after existing `@import` rules so
// leading `@layer` declarations stay first and all `@import` rules remain consecutive.
function insertStylesheetImport(contents, importRule) {
  const text = contents.toString("utf8");
  const matches = [...text.matchAll(/^@import\b[^\n]*\n?/gm)];
  if (matches.length === 0) return Buffer.from(`${importRule}${text}`);
  const last = matches[matches.length - 1];
  const index = (last.index ?? 0) + last[0].length;
  return Buffer.from(`${text.slice(0, index)}${importRule}${text.slice(index)}`);
}

const stylesheetImports = { "styles.css": '@import "./components.css";\n' };

/**
 * Writes only files whose bytes changed. Rewriting an identical file still restarts whatever
 * watches it, so a rebuild would otherwise reload the page once per copied font.
 */
async function copyIfChanged(from, to, extraImport = "") {
  const [contents, current] = await Promise.all([
    readFile(from),
    readFile(to).catch(() => undefined),
  ]);
  const next = extraImport ? insertStylesheetImport(contents, extraImport) : contents;
  if (current?.equals(next)) return;
  await mkdir(dirname(to), { recursive: true });
  await writeFile(to, next);
}

// Copy standalone assets: fonts, client logos, and anything else a stylesheet or module refers to.
async function copyAssets(directory, relative = "") {
  for (const item of await readdir(directory, { withFileTypes: true })) {
    const next = join(relative, item.name);
    if (item.isDirectory()) {
      await copyAssets(join(directory, item.name), next);
      continue;
    }
    if (!item.isFile()) continue;
    await copyIfChanged(join(directory, item.name), join(output, next));
  }
}

// Copy every stylesheet except those under `assets`, which `copyAssets` already handled.
async function copyStyles(directory, relative = "") {
  for (const item of await readdir(directory, { withFileTypes: true })) {
    const next = join(relative, item.name);
    if (item.isDirectory()) {
      if (item.name !== "assets") await copyStyles(join(directory, item.name), next);
      continue;
    }
    if (!item.isFile() || !item.name.endsWith(".css")) continue;
    await copyIfChanged(join(directory, item.name), join(output, next), stylesheetImports[next]);
  }
}

// Vite bundles the JavaScript and extracts component styles into `dist/components.css`.
await copyAssets(join(source, "assets"), "assets");
await copyStyles(source);
