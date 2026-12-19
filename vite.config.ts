import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import path from 'path';

const host = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async () => ({
  plugins: [svelte({
    preprocess: vitePreprocess()
  })],
  
  resolve: {
    alias: {
      '$lib': path.resolve('./src/lib')
    }
  },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1421,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1422,
        }
      : undefined,
    watch: {
      // 3. tell vite to ignore watching `src-tauri`
      ignored: [
        "**/src-tauri/**",
        // Agent worktrees are full checkouts of this repo living *under* the
        // project root. Watching them makes chokidar open a directory handle
        // per worktree per source dir — with a dozen live worktrees that runs
        // the dev server into six figures of handles and the WebView locks up
        // on reload. Nothing under here is ever served.
        "**/.claude/**",
        // E2E runtime artifacts churn constantly while the suite runs.
        "**/e2e/.state/**",
        "**/e2e/.report/**",
        "**/e2e/.artifacts/**",
        // Agent state and build artifacts, never frontend sources.
        "**/docs/**",
        "**/dist/**",
        "**/target/**",
        "**/scripts/**",
      ],
    },
  },
}));