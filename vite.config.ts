import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { cloudTipsUrl, loadSupport } from "./scripts/support.mjs";

// https://vitejs.dev/config/
export default defineConfig({
  plugins: [react()],
  define: {
    __SUPPORT_ADDRESSES__: JSON.stringify(loadSupport()),
    __CLOUDTIPS_URL__: JSON.stringify(cloudTipsUrl),
    __BUILD_COMMIT__: JSON.stringify(process.env.GITHUB_SHA?.match(/^[a-f0-9]{40}$/)?.[0].slice(0, 7) ?? ''),
  },
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    // Keep QR codes out of the initial JS bundle. Only the selected image is loaded.
    assetsInlineLimit: file => /[\\/]support-[a-z]+\.svg$/.test(file) ? false : undefined,
    target: "esnext",
    minify: !process.env.TAURI_DEBUG,
    sourcemap: !!process.env.TAURI_DEBUG,
  },
});
