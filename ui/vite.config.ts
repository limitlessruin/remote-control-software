import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { viteSingleFile } from "vite-plugin-singlefile";

export default defineConfig({
  plugins: [react(), viteSingleFile()],
  // THIRD_PARTY_LICENSES.txt lies in the repository root.
  server: { fs: { allow: [".."] } },
  build: {
    target: "es2020",
    assetsInlineLimit: 1024 * 1024,
    cssCodeSplit: false,
    outDir: "dist",
    emptyOutDir: true,
  },
});
