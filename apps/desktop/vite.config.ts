import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

/**
 * `npm run dev:mock` only: loads the in-browser backend before the app starts,
 * so the window runs in a plain browser without the hub. No other mode, and no
 * build, ever gets this script.
 */
function mockBackend(): Plugin {
  const entry = /<script\b[^>]*\bsrc="\/src\/main\.tsx"[^>]*>/;
  const tag = '<script type="module" src="/src/mock/install.ts"></script>';
  return {
    name: "clipperfeed-mock-backend",
    apply: "serve",
    transformIndexHtml(html) {
      return entry.test(html) ? html.replace(entry, (found) => `${tag}\n    ${found}`) : html.replace("</head>", `  ${tag}\n  </head>`);
    },
  };
}

// Tauri expects a dev server on a fixed port with clear errors (see the
// Tauri 2 frontend guide). outDir is relative to apps/desktop.
export default defineConfig(({ command, mode }) => ({
  plugins: [react(), ...(command === "serve" && mode === "mock" ? [mockBackend()] : [])],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    target: "es2022",
    outDir: "dist",
  },
}));
