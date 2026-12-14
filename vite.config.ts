import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { loadSupport } from "./scripts/support.mjs";

// https://vitejs.dev/config/
export default defineConfig({
  plugins: [react()],
  define: {
    __SUPPORT_ADDRESSES__: JSON.stringify(loadSupport()),
  },
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "esnext",
    minify: !process.env.TAURI_DEBUG ? "esbuild" : false,
    sourcemap: !!process.env.TAURI_DEBUG,
  },
});
