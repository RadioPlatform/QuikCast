import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// One script and one stylesheet with fixed names: src/ui.rs embeds and serves them.
// The output is checked in, so building Quikcast never needs Node.
export default defineConfig({
  base: "./",
  publicDir: false,
  plugins: [react()],
  build: {
    outDir: "dist",
    emptyOutDir: true,
    assetsInlineLimit: 0,
    cssCodeSplit: false,
    modulePreload: false,
    target: "es2022",
    rollupOptions: {
      input: "src/main.tsx",
      output: {
        format: "iife",
        entryFileNames: "app.js",
        assetFileNames: (asset) =>
          asset.names[0]?.endsWith(".css") ? "style.css" : "[name][extname]",
      },
    },
  },
  test: {
    environment: "jsdom",
    environmentOptions: { jsdom: { url: "http://127.0.0.1:9090/console" } },
    setupFiles: "src/test/setup.ts",
    restoreMocks: true,
  },
});
