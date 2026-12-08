import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";

import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

const VIRTUAL = "\0mcp-client-protocol-only";

/**
 * `@modelcontextprotocol/ext-apps` only needs `Protocol` from `@modelcontextprotocol/client`, but
 * that package's index also exports HTTP/SSE/OAuth transports (fetch, EventSource, ajv). They would
 * bloat the file and trip the strict MCP App CSP (`default-src 'none'`). This plugin resolves the
 * bare import to a module re-exporting just `Protocol` from the SDK's internal chunk, found by
 * reading the SDK's own index so it survives hash changes in the chunk file name.
 */
function protocolOnly(): Plugin {
  return {
    name: "stackspirit:mcp-client-protocol-only",
    enforce: "pre",
    resolveId(source) {
      return source === "@modelcontextprotocol/client" ? VIRTUAL : null;
    },
    load(id) {
      if (id !== VIRTUAL) return null;
      const require = createRequire(import.meta.url);
      const dist = dirname(require.resolve("@modelcontextprotocol/client"));
      const index = readFileSync(join(dist, "index.mjs"), "utf8");
      const m = index.match(/(\w+) as Protocol\b[^]*?from "\.\/(src-[\w-]+\.mjs)"/);
      const file = m ? join(dist, m[2]!) : "";
      if (!m || !existsSync(file)) {
        throw new Error("spirit-mcp-app: cannot locate Protocol in @modelcontextprotocol/client");
      }
      return `export { ${m[1]} as Protocol } from ${JSON.stringify(file)};`;
    },
  };
}

// One self-contained HTML file: JS and CSS are inlined, nothing is fetched at runtime.
export default defineConfig({
  plugins: [protocolOnly(), react(), viteSingleFile()],
  resolve: {
    // The shipped file must stay under 350 KiB. react-dom alone is ~190 KB, so the build swaps
    // React for its API-compatible Preact layer; source, types and tests stay on React 19.
    alias: [
      { find: /^react-dom\/client$/, replacement: "preact/compat/client" },
      { find: /^react-dom$/, replacement: "preact/compat" },
      { find: /^react\/jsx-runtime$/, replacement: "preact/jsx-runtime" },
      { find: /^react$/, replacement: "preact/compat" },
    ],
  },
  build: {
    target: "es2022",
    cssCodeSplit: false,
    modulePreload: false, // Vite's preload polyfill contains a fetch() call
    assetsInlineLimit: 100_000_000,
    chunkSizeWarningLimit: 100_000,
    rollupOptions: {
      // Only `Protocol` is used from the SDK; mark its package as side-effect free so Rollup can
      // drop everything else in the internal chunk.
      treeshake: { moduleSideEffects: (id) => !/@modelcontextprotocol[\\/](client|core)[\\/]|[\\/]zod[\\/]/.test(id) },
    },
    reportCompressedSize: false,
  },
});
