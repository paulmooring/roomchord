import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [solid()],
  server: {
    proxy: {
      "/health": "http://127.0.0.1:3000",
    },
  },
});
