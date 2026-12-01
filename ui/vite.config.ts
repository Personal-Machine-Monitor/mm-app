import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// `npm run dev` proxies the API to a running mm-core, which only accepts its own Host and Origin.
const core = "http://127.0.0.1:47471";

export default defineConfig({
  plugins: [svelte()],
  build: { outDir: "dist", emptyOutDir: true },
  server: {
    proxy: {
      "/api": { target: core, changeOrigin: true, ws: true, headers: { origin: core } },
    },
  },
});
