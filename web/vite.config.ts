import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, runnerImport } from "vite";

const shareDomain = process.env.VERCEL_PROJECT_PRODUCTION_URL || process.env.VERCEL_URL;

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      // Search engines and link previews want full addresses, which only the deployment knows.
      name: "absolute-addresses",
      transformIndexHtml(html) {
        if (!shareDomain) return html;
        const site = `https://${shareDomain}/`;
        return html
          .replaceAll('content="/redpanda-social.png"', `content="${site}redpanda-social.png"`)
          .replace("</head>", `  <link rel="canonical" href="${site}" />\n    <meta property="og:url" content="${site}" />\n  </head>`);
      },
    },
    {
      // The built page has its text without JavaScript too.
      name: "prerender",
      apply: "build",
      async transformIndexHtml(html) {
        const { module } = await runnerImport<typeof import("./src/prerender")>("./src/prerender.tsx");
        return html.replace('<div id="root"></div>', () => `<div id="root">${module.html()}</div>`);
      },
    },
  ],
});
