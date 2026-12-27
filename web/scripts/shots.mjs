// Takes the app pictures of the website from the app's browser preview, which only has made-up mail.
//   pnpm exec vite --port 1437            in the repository root
//   node scripts/shots.mjs [output]       in web/, writes to public/ unless told otherwise
import { chromium } from "@playwright/test";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";

const out = process.argv[2] ?? "public";
const app = process.env.APP_URL ?? "http://localhost:1437/";
const browser = await chromium.launch({ headless: true });

async function shoot(theme, act, { width = 1280, height = 820, clip } = {}) {
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: theme, locale: "en-US" });
  // A fixed morning, so every run gives the same times.
  await context.clock.setFixedTime(new Date(2026, 11, 14, 11, 49));
  await context.addInitScript(() => localStorage.setItem("redpanda-settings", JSON.stringify({ state: { language: "en" }, version: 0 })));
  const page = await context.newPage();
  await page.goto(app);
  await page.getByText("Homepage draft for review").first().waitFor();
  await page.getByRole("button", { name: "Later" }).click();
  await act(page);
  await page.waitForTimeout(700);
  const png = await page.screenshot({ clip: typeof clip === "function" ? await clip(page) : clip });
  await context.close();
  return `data:image/png;base64,${png.toString("base64")}`;
}

/** Writes a WebP. With a second picture, that one shows right of a slanted line. */
async function save(name, first, second, scale = 1) {
  const page = await browser.newPage();
  const data = await page.evaluate(
    async ([first, second, scale]) => {
      const load = async (src) => {
        const image = new Image();
        image.src = src;
        await image.decode();
        return image;
      };
      const a = await load(first);
      const canvas = document.createElement("canvas");
      canvas.width = Math.round(a.width * scale);
      canvas.height = Math.round(a.height * scale);
      const { width: w, height: h } = canvas;
      const context = canvas.getContext("2d");
      context.imageSmoothingQuality = "high";
      context.drawImage(a, 0, 0, w, h);
      if (second) {
        context.beginPath();
        for (const [x, y] of [[0.58, 0], [1, 0], [1, 1], [0.42, 1]]) context.lineTo(x * w, y * h);
        context.clip();
        context.drawImage(await load(second), 0, 0, w, h);
      }
      return canvas.toDataURL("image/webp", 0.86);
    },
    [first, second, scale],
  );
  await writeFile(join(out, name), Buffer.from(data.split(",")[1], "base64"));
  await page.close();
}

const openFirst = async (page) => {
  await page.getByText("Homepage draft for review").first().click();
  await page.mouse.move(1000, 700);
};

try {
  // Phones get only the message list, the whole window would be too small to read.
  const list = { clip: { x: 231, y: 32, width: 384, height: 500 } };
  const nothing = async () => {};
  const claude = (size) => shoot("light", async (page) => {
    await page.getByRole("button", { name: "Settings" }).click();
    await page.getByRole("tab", { name: "Claude Access" }).click();
    await page.getByRole("switch").first().click();
    await page.getByRole("button", { name: "What Claude can do" }).click();
    // Down to the tools that write, and what Claude can't do.
    await page.getByText("Claude can't delete, move or archive").scrollIntoViewIfNeeded();
  }, { ...size, clip: (page) => page.getByRole("dialog").last().boundingBox() });
  await Promise.all([
    Promise.all([shoot("light", openFirst), shoot("dark", openFirst)]).then(([light, dark]) =>
      Promise.all([save("redpanda-inbox.webp", light, dark), save("redpanda-inbox-small.webp", light, dark, 0.5)]),
    ),
    Promise.all([shoot("light", nothing, list), shoot("dark", nothing, list)]).then(([light, dark]) =>
      save("redpanda-inbox-phone.webp", light, dark),
    ),
    claude({ height: 556 }).then((shot) => save("feature-claude.webp", shot)),
    claude({ width: 400, height: 500 }).then((shot) => save("feature-claude-phone.webp", shot)),
    shoot("light", async (page) => {
      await page.getByPlaceholder("Search all mail").fill("copenhagen");
      // The search on the mail servers ends a moment after the offline one.
      await page.waitForTimeout(1500);
      await page.getByText("Re: Weekend in Copenhagen").first().click();
    }, { clip: { x: 231, y: 32, width: 760, height: 460 } }).then((shot) => save("feature-search.webp", shot)),
    shoot("light", async (page) => {
      await page.getByRole("button", { name: "Subscriptions" }).click();
      await page.getByText("Lumen Mode").last().hover();
    }, { clip: { x: 231, y: 32, width: 384, height: 460 } }).then((shot) => save("feature-newsletters.webp", shot)),
  ]);
} finally {
  await browser.close();
}
