// A Vite server in mock mode for one browser suite. Each suite gets its own cache folder
// (node_modules/.vite-<name>-test), so suites that run at the same time do not block each other.
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

export async function serveMock(name) {
  const root = fileURLToPath(new URL("..", import.meta.url));
  const server = await createServer({ root, cacheDir: `node_modules/.vite-${name}-test`, mode: "mock", logLevel: "silent",
    server: { port: 0, strictPort: false, host: "127.0.0.1", hmr: false } });
  await server.listen();
  const { port } = server.httpServer.address();
  return { base: `http://127.0.0.1:${port}`, close: () => server.close() };
}
