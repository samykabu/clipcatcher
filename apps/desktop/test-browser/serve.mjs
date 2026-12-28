// Starts the dev server and headless Edge for the editor's browser tests.
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { chromium } from "playwright-core";

export async function start() {
  const root = fileURLToPath(new URL("..", import.meta.url));
  const server = await createServer({ root, configFile: root + "vite.config.ts", logLevel: "error",
    server: { port: 0, strictPort: false, host: "127.0.0.1", hmr: false, watch: null }, optimizeDeps: { noDiscovery: false } });
  await server.listen();
  const { port } = server.httpServer.address();
  const browser = await chromium.launch({ channel: "msedge", headless: true });
  return {
    url: (path) => `http://127.0.0.1:${port}/${path}`,
    browser,
    async stop() { await browser.close(); await server.close(); },
  };
}
