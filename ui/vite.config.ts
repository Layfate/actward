import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// In development, run `actward serve` with ACTWARD_DEV_ORIGIN=http://localhost:5173
// and open http://localhost:5173/#token=<token from ~/.actward/token>.
export default defineConfig({
  plugins: [react()],
  server: {
    proxy: {
      "/api": { target: "http://127.0.0.1:7878", changeOrigin: true },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    sourcemap: false,
  },
});
