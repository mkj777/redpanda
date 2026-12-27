import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, runnerImport } from "vite";

export default defineConfig({
  build: { rollupOptions: { input: ["index.html", "claude-mcp.html"] } },
  plugins: [
    react(),
    tailwindcss(),
    {
      // The built page has its text without JavaScript too.
      name: "prerender",
      apply: "build",
      async transformIndexHtml(html, { path }) {
        const { module } = await runnerImport<typeof import("./src/prerender")>("./src/prerender.tsx");
        return html.replace('<div id="root"></div>', () => `<div id="root">${module.html(path)}</div>`);
      },
    },
  ],
});
