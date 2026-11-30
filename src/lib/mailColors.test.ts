import { describe, expect, it } from "vitest";
import { contrast, darkSurface, hasDarkVersion, isPlainHtml, parseColor, readable, type Rgba, lightQuery } from "./mailColors";

const canvas = parseColor("#161514")!;

describe("mail colours", () => {
  it("reads the colour forms of computed styles and CSS variables", () => {
    expect(parseColor("rgb(1, 2, 3)")).toEqual([1, 2, 3, 1]);
    expect(parseColor("rgba(0, 0, 0, 0)")).toEqual([0, 0, 0, 0]);
    expect(parseColor("#fff")).toEqual([255, 255, 255, 1]);
    expect(parseColor("color(srgb 1 0 0)")).toBeNull();
  });

  it("turns white into the pane and keeps tints apart", () => {
    const white = darkSurface([255, 255, 255, 1], canvas);
    expect(contrast(white, canvas)).toBeLessThan(1.05);
    const grey = darkSurface(parseColor("#d6d6d5")!, canvas);
    expect(contrast(grey, white)).toBeGreaterThan(1.2);
    expect(contrast(grey, [255, 255, 255, 1])).toBeGreaterThan(4.5);
  });

  it("fixes text that disappears into its background", () => {
    // FYRST: dark grey text on its own dark grey.
    const fixed = readable(parseColor("#4c4c4c")!, parseColor("#2b2b2b")!) as Rgba;
    expect(contrast(fixed, parseColor("#2b2b2b")!)).toBeGreaterThanOrEqual(4.5);
    // Framer: white on white.
    const dark = readable([255, 255, 255, 1], [255, 255, 255, 1]) as Rgba;
    expect(contrast(dark, [255, 255, 255, 1])).toBeGreaterThanOrEqual(4.5);
    expect(readable([235, 230, 224, 1], canvas)).toBeNull();
  });

  it("tells text-only mails from designed ones", () => {
    // Apple Mail signature: transparent spans only.
    expect(isPlainHtml('<div><span style="background-color: rgba(255, 255, 255, 0);">Grüße</span></div>')).toBe(true);
    expect(isPlainHtml('<table bgcolor="#fff"><tr><td>x</td></tr></table>')).toBe(false);
    expect(isPlainHtml('<style>.card{background:#f6f8fa}</style><div class="card">x</div>')).toBe(false);
    expect(hasDarkVersion("<style>@media (prefers-color-scheme: dark){a{color:#fff}}</style>")).toBe(true);
    expect(hasDarkVersion("<p>dark mode</p>")).toBe(false);
  });
});

describe("lightQuery", () => {
  it("answers only the colour scheme and keeps the rest of the query", () => {
    expect(lightQuery("(prefers-color-scheme: dark)")).toBe("(min-width: 999999px)");
    expect(lightQuery("(prefers-color-scheme:light) and (max-width: 600px)")).toBe("(min-width: 0px) and (max-width: 600px)");
    expect(lightQuery("not all and (prefers-color-scheme: dark)")).toBe("not all and (min-width: 999999px)");
  });
});
