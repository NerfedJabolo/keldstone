import { defineConfig } from "vite";

export default defineConfig({
  build: {
    outDir: "../public",
    emptyOutDir: true,
  },
  server: {
    proxy: {
      "/api": "http://127.0.0.1:3000",
      "/_keldstone": "http://127.0.0.1:3000",
    },
  },
});
