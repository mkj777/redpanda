// Page behavior from issue #29 and the design revisions. The primary installer link has
// data-testid="download" because its accessible name changes by platform.
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

const REPO = "https://github.com/mkj777/redpanda";
const LATEST = `${REPO}/releases/latest`;
const API = "https://api.github.com/repos/mkj777/redpanda/releases/latest";
const asset = (name: string) => `${REPO}/releases/download/v9.8.7/${name}`;
const EXE = asset("redpanda_9.8.7_x64-setup.exe");
const DMG = asset("redpanda_9.8.7_universal.dmg");
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Safari/605.1.15";
const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1";

/** GitHub is never asked for real: its answer changes with every release and is rate limited. */
async function github(page: Page, status = 200) {
  const names = [
    "latest.json",
    "redpanda_9.8.7_universal.dmg",
    "redpanda_9.8.7_x64-setup.exe",
    "redpanda_9.8.7_x64-setup.exe.sig",
    "redpanda_9.8.7_x64_en-US.msi",
    "redpanda_universal.app.tar.gz",
  ];
  await page.route("https://api.github.com/**", (route) =>
    route.fulfill({
      status,
      headers: { "access-control-allow-origin": "*" },
      json:
        status === 200
          ? { tag_name: "v9.8.7", html_url: LATEST, assets: names.map((name) => ({ name, browser_download_url: asset(name) })) }
          : { message: "rate limited" },
    }),
  );
}

async function open(page: Page, status = 200) {
  await github(page, status);
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
}

test.describe("first impression", () => {
  test("says what redpanda is", async ({ page }) => {
    await open(page);
    await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
    await expect(page).toHaveTitle(/redpanda/i);
    await expect(page.locator("main")).toContainText(/mail/i);
    const actions = page.getByRole("group", { name: "Download and source" });
    await expect(actions.getByTestId("download")).toBeInViewport({ ratio: 1 });
    await expect(actions.getByRole("link", { name: "GitHub" })).toHaveAttribute("href", REPO);
  });

  test("keeps the download button color while its icon animates", async ({ page }) => {
    await open(page);
    const download = page.getByTestId("download");
    const before = await download.evaluate((el) => getComputedStyle(el).backgroundColor);
    await download.hover();
    await expect(download.locator(".download-letter")).toHaveCSS("opacity", "1");
    await expect(download).toHaveCSS("background-color", before);
  });

  test("is found and shared well", async ({ page, request, baseURL }) => {
    await open(page);
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
    const description = await page.locator('meta[name="description"]').getAttribute("content");
    expect(description!.length).toBeGreaterThan(50);
    expect(description!.length).toBeLessThan(170);
    await expect(page.locator('meta[property="og:title"]')).toHaveAttribute("content", /redpanda/i);
    await expect(page.locator('link[rel="canonical"]')).toHaveAttribute("href", "https://www.redpandamail.app/");
    await expect(page.locator('meta[property="og:url"]')).toHaveAttribute("content", "https://www.redpandamail.app/");
    await expect(page.locator('meta[property="og:image"]')).toHaveAttribute("content", /^https:\/\/www\.redpandamail\.app\//);
    for (const [selector, attribute] of [
      ['meta[property="og:image"]', "content"],
      ['link[rel="icon"]', "href"],
    ]) {
      const url = await page.locator(selector).first().getAttribute(attribute);
      // The shared image may name the final domain, the file has to be part of the page.
      const file = await request.get(baseURL + new URL(url!, baseURL).pathname);
      expect(file.headers()["content-type"], url!).toMatch(/^image\//);
    }
  });

  for (const viewport of [{ width: 1440, height: 900 }, { width: 1024, height: 700 }, { width: 390, height: 844 }]) {
    test(`shows the app below the download without scrolling at ${viewport.width} pixels`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await open(page);
      const shot = page.getByRole("img", { name: /redpanda inbox window/ });
      await expect(shot).toBeInViewport({ ratio: 0.1 });
      const note = (await page.getByText("Free and open source").boundingBox())!;
      expect(note.y + note.height).toBeLessThan((await shot.boundingBox())!.y);
    });
  }

  test("can be read without JavaScript", async ({ browser, baseURL }) => {
    const context = await browser.newContext({ baseURL, javaScriptEnabled: false });
    const page = await context.newPage();
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.getByTestId("download")).toHaveAttribute("href", LATEST);
    await context.close();
  });

  test("shows the real app", async ({ page }) => {
    await open(page);
    const shot = page.getByRole("img", { name: /redpanda.*(window|app|inbox)|(window|app|inbox).*redpanda/i }).first();
    await shot.scrollIntoViewIfNeeded();
    await expect(shot).toBeVisible();
  });
});

test.describe("search", () => {
  test("names the app the way people search for it", async ({ page }) => {
    await open(page);
    await expect(page).toHaveTitle(/red panda mail/i);
    await expect(page.locator("main")).toContainText("Red Panda Mail");
    const data = JSON.parse((await page.locator('script[type="application/ld+json"]').textContent())!);
    const app = data["@graph"].find((node: { "@type": string }) => node["@type"] === "SoftwareApplication");
    expect(app.alternateName).toContain("Red Panda Mail");
  });

  test("lists every page in the sitemap under its own address", async ({ page, request }) => {
    await github(page);
    expect(await (await request.get("/robots.txt")).text()).toContain("https://www.redpandamail.app/sitemap.xml");
    const urls = [...(await (await request.get("/sitemap.xml")).text()).matchAll(/<loc>(.+?)<\/loc>/g)].map((m) => m[1]);
    expect(urls).toHaveLength(2);
    for (const url of urls) {
      await page.goto(new URL(url).pathname);
      await expect(page.locator('link[rel="canonical"]')).toHaveAttribute("href", url);
      await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
    }
  });

  test("leads from the home page to the page about Claude", async ({ page }) => {
    const errors: string[] = [];
    page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    page.on("pageerror", (e) => errors.push(String(e)));
    await page.emulateMedia({ reducedMotion: "reduce" });
    await open(page);
    await page.getByRole("link", { name: "How Claude works with your mail" }).click();
    await expect(page.getByRole("heading", { level: 1 })).toContainText("MCP");
    for (const width of [360, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0);
    }
    const { violations } = await new AxeBuilder({ page }).analyze();
    expect(violations.map((v) => v.id)).toEqual([]);
    expect(errors).toEqual([]);
  });
});

test.describe("download", () => {
  for (const [system, userAgent, href, name] of [
    ["Windows", WINDOWS, EXE, /windows/i],
    ["macOS", MAC, DMG, /mac/i],
  ] as const) {
    test.describe(system, () => {
      test.use({ userAgent });
      test("leads straight to the installer", async ({ page }) => {
        await open(page);
        const link = page.getByTestId("download");
        await expect(link).toHaveAttribute("href", href);
        await expect(link).toHaveText(name);
      });
      test("still works when GitHub does not answer", async ({ page }) => {
        await open(page, 403);
        await expect(page.getByTestId("download")).toHaveAttribute("href", LATEST);
      });
    });
  }

  test.describe("a phone", () => {
    test.use({ userAgent: IPHONE, viewport: { width: 390, height: 844 } });
    test("is not offered an installer it cannot use", async ({ page }) => {
      const asked = page.waitForResponse(API);
      await open(page);
      await asked;
      await expect(page.getByTestId("download")).toHaveAttribute("href", LATEST);
    });
  });

  test("offers both systems and says what they need", async ({ page }) => {
    await open(page);
    await expect(page.locator(`a[href="${EXE}"]`).first()).toBeAttached();
    await expect(page.locator(`a[href="${DMG}"]`).first()).toBeAttached();
    const main = page.locator("main");
    await expect(main).toContainText(/Windows 10/);
    await expect(main).toContainText(/macOS 11/);
    // The Windows installer is not signed yet, nobody should be surprised by the warning.
    await expect(main).toContainText(/SmartScreen/);
  });

  test("links to the source", async ({ page }) => {
    await open(page);
    await expect(page.locator(`a[href="${REPO}"]`).first()).toBeAttached();
  });
});

test.describe("hero", () => {
  test("zooms the photo on entry and scrolls the hero out with the page", async ({ page }) => {
    await open(page);
    const zoom = await page.locator(".hero-photo").evaluate(async (photo) => {
      const animation = photo.getAnimations().find((entry) => entry instanceof CSSAnimation && entry.animationName === "hero-zoom");
      if (!animation) return null;
      animation.pause();
      await animation.ready;
      animation.currentTime = 0;
      const before = new DOMMatrixReadOnly(getComputedStyle(photo).transform).a;
      animation.finish();
      const after = new DOMMatrixReadOnly(getComputedStyle(photo).transform).a;
      return { before, after, iterations: animation.effect!.getTiming().iterations };
    });
    expect(zoom).toEqual({ before: 1, after: 1.04, iterations: 1 });

    await page.evaluate(() => window.scrollTo(0, 360));
    const hero = page.getByRole("region", { name: "redpanda", exact: true });
    expect((await hero.boundingBox())!.y).toBeCloseTo(-360);
    await expect(page.locator("#inbox")).toBeInViewport();
  });

  test("does not take over the scrolling", async ({ page }) => {
    await open(page);
    await page.mouse.move(700, 450);
    await page.mouse.wheel(0, 600);
    await expect.poll(() => page.evaluate(() => window.scrollY)).toBeGreaterThan(500);
    await page.keyboard.press("End");
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollHeight - window.innerHeight - window.scrollY))
      .toBeLessThan(5);
  });
});

test.describe("less motion", () => {
  test.use({ contextOptions: { reducedMotion: "reduce" } });
  test("nothing moves and everything is there", async ({ page }) => {
    await open(page);
    await page.waitForTimeout(500);
    const running = () => page.evaluate(() => document.getAnimations().filter((a) => a.playState === "running").length);
    expect(await running()).toBe(0);
    for (const heading of await page.getByRole("heading").all()) {
      await heading.scrollIntoViewIfNeeded();
      await expect(heading).toBeVisible();
      // Faded out counts as visible for Playwright, not for a reader.
      const opacity = () =>
        heading.evaluate((el) => {
          let value = 1;
          for (let e: Element | null = el; e; e = e.parentElement) value *= Number(getComputedStyle(e).opacity);
          return value;
        });
      await expect.poll(opacity).toBeGreaterThan(0.95);
    }
    expect(await running()).toBe(0);
  });
});

test.describe("quality", () => {
  for (const width of [360, 768, 1024, 1440, 2560]) {
    test(`fits ${width} pixels`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await open(page);
      const height = await page.evaluate(() => document.documentElement.scrollHeight);
      for (let y = 0; y < height; y += 800) {
        await page.evaluate((y) => window.scrollTo(0, y), y);
        const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(over, `at ${y}`).toBeLessThanOrEqual(0);
      }
      await page.evaluate(() => window.scrollTo(0, 0));
      await expect(page.getByTestId("download")).toBeInViewport({ ratio: 1 });
    });
  }

  for (const colorScheme of ["light", "dark"] as const) {
    test(`is accessible with a ${colorScheme} system`, async ({ browser, baseURL }) => {
      const context = await browser.newContext({ baseURL, colorScheme, reducedMotion: "reduce" });
      const page = await context.newPage();
      await open(page);
      const { violations } = await new AxeBuilder({ page }).analyze();
      expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(", ")}`)).toEqual([]);
      await context.close();
    });
  }

  test("asks nobody but GitHub and reports no errors", async ({ page, baseURL }) => {
    const elsewhere: string[] = [];
    const errors: string[] = [];
    page.on("request", (r) => {
      const url = new URL(r.url());
      if (!url.protocol.startsWith("http") || url.origin === baseURL || r.url() === API) return;
      elsewhere.push(r.url());
    });
    page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
    page.on("pageerror", (e) => errors.push(String(e)));
    await open(page);
    const height = await page.evaluate(() => document.documentElement.scrollHeight);
    for (let y = 0; y < height; y += 600) {
      await page.evaluate((y) => window.scrollTo(0, y), y);
      await page.waitForTimeout(50);
    }
    expect(elsewhere).toEqual([]);
    expect(errors).toEqual([]);
  });
});
