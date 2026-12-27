import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const shareDomain = process.env.VERCEL_PROJECT_PRODUCTION_URL || process.env.VERCEL_URL;

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      name: "absolute-social-image",
      transformIndexHtml(html) {
        if (!shareDomain) return html;
        const image = new URL("/redpanda-social.png", `https://${shareDomain}`);
        return html.replace('content="/redpanda-social.png"', `content="${image.href}"`);
      },
    },
  ],
});
