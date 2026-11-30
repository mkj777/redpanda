/**
 * Colours of a mail in the reading pane. Mails are made for white, some carry their own dark
 * version, and some get that version wrong. After the mail is laid out, light surfaces of mails
 * without a dark version turn dark, and every text that is hard to read on what lies behind it
 * gets a colour that is.
 */

export type Rgba = [number, number, number, number];

/** WCAG AA for body text. */
const MIN_CONTRAST = 4.5;
/** Backgrounds above this luminance count as light and turn dark. */
const LIGHT = 0.4;

/** Reads `rgb()`, `rgba()` and `#hex`, the forms computed styles and our CSS variables use. */
export function parseColor(value: string): Rgba | null {
  const v = value.trim();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(v);
  if (hex) {
    const h = hex[1].length === 3 ? [...hex[1]].map((c) => c + c).join("") : hex[1];
    return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)).concat(1) as Rgba;
  }
  const m = /^rgba?\(([^)]+)\)$/i.exec(v);
  if (!m) return null;
  const p = m[1].split(/[\s,/]+/).filter(Boolean).map(Number);
  if (p.length < 3 || p.some(Number.isNaN)) return null;
  return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1];
}

export function css([r, g, b]: Rgba) {
  return `rgb(${Math.round(r)}, ${Math.round(g)}, ${Math.round(b)})`;
}

/** `top` laid over `under`, which is opaque. */
function over(top: Rgba, under: Rgba): Rgba {
  const a = top[3];
  return [0, 1, 2].map((i) => top[i] * a + under[i] * (1 - a)).concat(1) as Rgba;
}

export function luminance([r, g, b]: Rgba) {
  const lin = (c: number) => {
    const s = c / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

export function contrast(a: Rgba, b: Rgba) {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

function toHsl([r, g, b]: Rgba): [number, number, number] {
  const [rr, gg, bb] = [r / 255, g / 255, b / 255];
  const max = Math.max(rr, gg, bb);
  const min = Math.min(rr, gg, bb);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  const h =
    max === rr ? (gg - bb) / d + (gg < bb ? 6 : 0) : max === gg ? (bb - rr) / d + 2 : (rr - gg) / d + 4;
  return [h / 6, s, l];
}

function fromHsl(h: number, s: number, l: number): Rgba {
  if (s === 0) return [l * 255, l * 255, l * 255, 1];
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  const ch = (t: number) => {
    const u = t < 0 ? t + 1 : t > 1 ? t - 1 : t;
    if (u < 1 / 6) return p + (q - p) * 6 * u;
    if (u < 1 / 2) return q;
    if (u < 2 / 3) return p + (q - p) * (2 / 3 - u) * 6;
    return p;
  };
  return [ch(h + 1 / 3) * 255, ch(h) * 255, ch(h - 1 / 3) * 255, 1];
}

/** A light surface turned dark: white becomes the pane, light tints become dark tints of the
 * same hue, so cards and stripes stay apart from each other. */
export function darkSurface(bg: Rgba, canvas: Rgba): Rgba {
  const [h, s, l] = toHsl(bg);
  const [ch, cs, cl] = toHsl(canvas);
  const level = Math.min(1, cl + (1 - l) * 0.7);
  return s < 0.12 ? fromHsl(ch, cs, level) : fromHsl(h, s * 0.8, level);
}

/** A text colour readable on `bg`: the colour itself when it is, else the same hue with its
 * lightness turned round, else lighter or darker until it is. */
export function readable(color: Rgba, bg: Rgba): Rgba | null {
  if (contrast(color, bg) >= MIN_CONTRAST) return null;
  const [h, s, l] = toHsl(color);
  const up = luminance(bg) < 0.18;
  let level = up ? Math.max(l, 1 - l) : Math.min(l, 1 - l);
  for (;;) {
    const c = fromHsl(h, s, level);
    if (contrast(c, bg) >= MIN_CONTRAST || level <= 0 || level >= 1) return c;
    level = up ? Math.min(1, level + 0.04) : Math.max(0, level - 0.04);
  }
}

/** A `@media` rule. Checked by shape: the rules come from the mail's frame, whose
 * `CSSMediaRule` is another class than the one of the app's window. */
export function isMediaRule(r: CSSRule): r is CSSMediaRule {
  return "media" in r && "cssRules" in r;
}

/** Calls `fn` with every `@media` rule of the document, nested ones too. */
export function eachMediaRule(doc: Document, fn: (r: CSSMediaRule) => void) {
  const walk = (rules: CSSRuleList) => {
    for (const r of Array.from(rules)) {
      if (isMediaRule(r)) fn(r);
      if ("cssRules" in r) walk((r as CSSGroupingRule).cssRules);
    }
  };
  for (const s of Array.from(doc.styleSheets)) {
    try {
      walk(s.cssRules);
    } catch {
      // A sheet that cannot be read is skipped.
    }
  }
}

const DARK_QUERY = /prefers-color-scheme\s*:\s*dark/i;

/** The mail brings its own dark version and the frame is showing it. */
function showsSenderDark(doc: Document) {
  if (!doc.defaultView?.matchMedia("(prefers-color-scheme: dark)").matches) return false;
  let dark = false;
  eachMediaRule(doc, (r) => {
    if (DARK_QUERY.test(r.conditionText)) dark = true;
  });
  return dark;
}

/** The query as it reads when the system is light: only the colour scheme is answered, every
 * other condition of the query stays. */
export function lightQuery(query: string) {
  return query.replace(/\(\s*prefers-color-scheme\s*:\s*(dark|light)\s*\)/gi, (_, scheme: string) =>
    scheme.toLowerCase() === "light" ? "(min-width: 0px)" : "(min-width: 999999px)",
  );
}

/** The mail has a dark version of its own. */
export function hasDarkVersion(html: string) {
  return DARK_QUERY.test(html);
}

const CLEAR = /^(transparent|none|inherit|initial|unset|rgba\([^)]*,\s*0(\.0+)?\s*\))/;

/** The mail is text without a design of its own: no background anywhere. Such mails show like
 * plain text, dark in the dark app. */
export function isPlainHtml(html: string) {
  if (/\bbgcolor\s*=|\bbackground\s*=/i.test(html)) return false;
  for (const m of html.matchAll(/background(?:-color|-image)?\s*:\s*([^;"'}]+)/gi)) {
    if (!CLEAR.test(m[1].trim().toLowerCase())) return false;
  }
  return true;
}

function hasText(el: Element) {
  for (const n of el.childNodes) if (n.nodeType === 3 && /\S/.test(n.nodeValue ?? "")) return true;
  return false;
}

const SIDES = ["top", "right", "bottom", "left"] as const;

/**
 * Makes the mail in `doc` readable on `canvas`. In dark mode light surfaces turn dark unless the
 * mail shows its own dark version, where only the page around it does. Everything is read first
 * and written after, so the layout is computed once.
 */
export function fitColors(doc: Document, dark: boolean, canvas: Rgba) {
  const win = doc.defaultView;
  if (!win || !doc.body) return;
  const own = dark && showsSenderDark(doc);
  const writes: [HTMLElement, string, string][] = [];
  // What lies behind each element: a colour, or null over an image.
  const behind = new Map<Element, Rgba | null>();
  const elements = [doc.documentElement, ...doc.documentElement.querySelectorAll("*")];
  for (const el of elements) {
    if (!(el instanceof win.HTMLElement)) continue;
    const parent = el.parentElement ? behind.get(el.parentElement) : canvas;
    const under = parent === undefined ? canvas : parent;
    const st = win.getComputedStyle(el);
    let bg = parseColor(st.backgroundColor);
    const image = st.backgroundImage !== "none";
    const page = el === doc.body || el === doc.documentElement;
    if (dark && bg && bg[3] > 0 && !image && (!own || page) && under) {
      const flat = over(bg, under);
      if (luminance(flat) > LIGHT) {
        bg = darkSurface(flat, canvas);
        writes.push([el, "background-color", css(bg)]);
      }
    }
    if (dark && !own) {
      for (const side of SIDES) {
        if (parseFloat(st.getPropertyValue(`border-${side}-width`)) === 0) continue;
        const b = parseColor(st.getPropertyValue(`border-${side}-color`));
        if (b && b[3] > 0 && luminance(b) > LIGHT) writes.push([el, `border-${side}-color`, css(darkSurface(b, canvas))]);
      }
    }
    const here = image ? null : bg && bg[3] > 0 && under ? over(bg, under) : under;
    behind.set(el, here);
    if (!here || !hasText(el)) continue;
    const color = parseColor(st.color);
    if (!color) continue;
    const fixed = readable(over(color, here), here);
    if (fixed) writes.push([el, "color", css(fixed)]);
  }
  for (const [el, prop, value] of writes) el.style.setProperty(prop, value, "important");
}
