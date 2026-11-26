import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri sets TAURI_DEV_HOST when developing on a physical phone. The desktop
// keeps binding loopback; the device needs the host's LAN address and HMR port.
const mobileHost = process.env.TAURI_DEV_HOST;

// Tauri expects a fixed dev port and a predictable build output.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: mobileHost || "127.0.0.1",
    hmr: mobileHost
      ? { protocol: "ws", host: mobileHost, port: 1421 }
      : undefined,
    watch: {
      // Native projects are huge; do not let Vite traverse them.
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    // WebKit on macOS 11+ / iOS 16+ (Tauri uses WKWebView).
    target: "safari15",
    sourcemap: false,
    chunkSizeWarningLimit: 900,
  },
});
