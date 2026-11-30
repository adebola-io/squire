import { retend } from "retend-web/plugins/vite";
import { defineConfig } from "vite";

const devPort = Number(process.env.SQUIRE_DEV_WEB_PORT ?? 4295);
const devBackend = process.env.SQUIRE_DEV_BACKEND ?? "http://127.0.0.1:4296";
const uiSource = new URL("../ui/src/", import.meta.url);

/**
 * Reads the shared components from source while serving, and from the built package
 * otherwise. The built bundle is a single module to Vite, so every rebuild of it
 * invalidates all of its importers and reloads the page. Source files hot-swap one at a
 * time instead.
 */
const uiAliases = [
  { find: /^squire-ui$/, replacement: new URL("index.ts", uiSource).pathname },
  { find: /^squire-ui\/styles\.css$/, replacement: new URL("styles.css", uiSource).pathname },
  { find: /^squire-ui\/fonts\.css$/, replacement: new URL("fonts.css", uiSource).pathname },
];

export default defineConfig(({ command }) => ({
  resolve: {
    alias: [
      ...(command === "serve" ? uiAliases : []),
      { find: "@", replacement: new URL("./src", import.meta.url).pathname },
    ],
  },
  plugins: [retend()],
  clearScreen: false,
  server: {
    host: "127.0.0.1",
    port: devPort,
    strictPort: true,
    proxy: {
      "/desktop": { target: devBackend, ws: true },
      "/attachments": devBackend,
    },
  },
  envPrefix: ["VITE_"],
}));
