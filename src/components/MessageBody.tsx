import { useEffect, useMemo, useRef, useState } from "react";
import { openExternal } from "@/lib/ipc";
import { composeTo } from "@/lib/actions";
import { isUndoKey } from "@/lib/undo";
import { cn, linkify } from "@/lib/format";
import { eachMediaRule, fitColors, hasDarkVersion, isPlainHtml, lightQuery, luminance, parseColor } from "@/lib/mailColors";
import type { Look } from "@/stores/settings";

function handleLink(href: string) {
  if (href.toLowerCase().startsWith("mailto:")) {
    const email = decodeURIComponent(href.slice(7).split("?")[0]);
    if (email) composeTo(email);
    return;
  }
  if (/^https?:\/\//i.test(href)) void openExternal(href);
}

/** The app's colours, read from its CSS variables. */
interface Theme {
  dark: boolean;
  canvas: string;
  text: string;
  muted: string;
  line: string;
  accent: string;
}

function readTheme(): Theme {
  const root = document.documentElement;
  const v = (name: string) => getComputedStyle(root).getPropertyValue(name).trim();
  return {
    dark: root.classList.contains("dark"),
    canvas: v("--mail-bg"),
    text: v("--text"),
    muted: v("--muted"),
    line: v("--border-strong"),
    accent: v("--accent"),
  };
}

/** The light theme of `index.css`, for a mail the user asked to see light inside the dark app. */
const LIGHT: Theme = {
  dark: false,
  canvas: "#ffffff",
  text: "#1c1917",
  muted: "#655d55",
  line: "#d3cbbf",
  accent: "#b45309",
};

/** The theme, kept current when the app switches between light and dark. */
export function useTheme() {
  const [theme, setTheme] = useState(readTheme);
  useEffect(() => {
    const observer = new MutationObserver(() =>
      setTheme((t) => (t.dark === document.documentElement.classList.contains("dark") ? t : readTheme())),
    );
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] });
    return () => observer.disconnect();
  }, []);
  return theme;
}

/** The mail as a page of its own. Long words break with `break-word`, not `anywhere`: that one
 * lets a table squeeze a column to a single character, a price then stands one digit per line.
 * In dark mode the mail sits on the pane's own colour, so it needs no padding and lines up with
 * the header above; on white it keeps some room to the edge. */
function srcdoc(html: string, allowRemote: boolean, t: Theme) {
  const img = allowRemote ? "data: https: http: rpimg:" : "data:";
  const csp = `default-src 'none'; img-src ${img}; style-src 'unsafe-inline'; font-src data:${allowRemote ? " https:" : ""}`;
  return `<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${csp}">
<style>
html{background:${t.canvas};color-scheme:${t.dark ? "dark" : "light"};overflow-y:hidden}
body{margin:0;padding:${t.dark ? "0" : "16px 20px"};font:14px/1.5 -apple-system,"Segoe UI",system-ui,sans-serif;color:${t.text};overflow-wrap:break-word}
img{max-width:100%;height:auto}
table{max-width:100%}
a{color:${t.accent}}
blockquote{margin:0 0 0 4px;padding-left:12px;border-left:2px solid ${t.line};color:${t.muted}}
pre{white-space:pre-wrap}
</style></head><body>${html}</body></html>`;
}

/** Shows a mail light while the window is dark: its dark rules stop applying, its light ones
 * apply always. */
function forceLight(d: Document) {
  d.documentElement.style.setProperty("color-scheme", "light", "important");
  eachMediaRule(d, (r) => {
    if (/prefers-color-scheme/i.test(r.conditionText)) r.media.mediaText = lightQuery(r.media.mediaText);
  });
}

/** Waits for the images of the mail, so they do not pop in after it is shown, but never long. */
function imagesLoaded(d: Document, ms: number) {
  const pending = Array.from(d.images).filter((img) => !img.complete);
  if (!pending.length) return Promise.resolve();
  return Promise.race([
    Promise.all(
      pending.map((img) => new Promise((done) => {
        img.addEventListener("load", done, { once: true });
        img.addEventListener("error", done, { once: true });
      })),
    ),
    new Promise((done) => setTimeout(done, ms)),
  ]);
}

/** Whether the page of the mail, its body or else the frame behind it, is dark. */
function looksDark(d: Document) {
  const win = d.defaultView;
  if (!win) return false;
  for (const el of [d.body, d.documentElement]) {
    const bg = parseColor(win.getComputedStyle(el).backgroundColor);
    if (bg && bg[3] > 0.5) return luminance(bg) < 0.2;
  }
  return false;
}

/** Puts the attributes of the mail's own `<body>`, kept as a marked element, back on the body. */
function restoreBody(d: Document) {
  const kept = d.body.querySelector("[data-rp-body]");
  if (!kept) return;
  for (const a of Array.from(kept.attributes)) if (a.name !== "data-rp-body") d.body.setAttribute(a.name, a.value);
  kept.replaceWith(...Array.from(kept.childNodes));
}

/**
 * Sanitized mail HTML in a sandboxed iframe: no scripts (no `allow-scripts`), remote content
 * blocked by CSP until allowed. `allow-same-origin` lets the parent measure the height and
 * intercept link clicks; without `allow-scripts` the mail itself can still run nothing.
 *
 * `onReady` fires once the mail is laid out with its images, or after a short wait for slow ones,
 * so the caller can show it in one piece instead of a frame that grows and images that pop in.
 */
export function HtmlBody({
  html,
  allowRemote,
  look,
  onLook,
  onReady,
}: {
  html: string;
  allowRemote: boolean;
  /** In the dark app: light shows the mail's light version, dark turns light mails dark. Without
   * one the mail shows as it was sent: dark when it has a dark version, else on white. Mails that
   * are only text show dark like plain text. */
  look?: Look;
  /** Tells whether the mail ended up dark, once it is laid out. */
  onLook?: (dark: boolean) => void;
  onReady?: () => void;
}) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [height, setHeight] = useState(120);
  const appTheme = useTheme();
  const own = useMemo(() => hasDarkVersion(html), [html]);
  const plain = useMemo(() => !own && isPlainHtml(html), [html, own]);
  // A text-only mail is turned dark like a chosen dark look; the other mails stay as sent.
  const chosen = appTheme.dark ? (look ?? (plain ? "dark" : undefined)) : undefined;
  const theme = appTheme.dark && (chosen === "light" || (!chosen && !own)) ? LIGHT : appTheme;
  const forced = chosen === "light";
  const looked = useRef(onLook);
  looked.current = onLook;
  const doc = useMemo(() => srcdoc(html, allowRemote, theme), [html, allowRemote, theme]);
  const ready = useRef(onReady);
  ready.current = onReady;
  // The document measured last, so a new one (images allowed) is told apart from the old.
  const shown = useRef<Document | null>(null);

  useEffect(() => {
    const frame = ref.current;
    if (!frame) return;
    let observer: ResizeObserver | null = null;
    let poll = 0;
    let alive = true;
    // Never leave a mail hidden, should the document not turn up as expected.
    const fallback = setTimeout(() => ready.current?.(), 3000);
    const attach = () => {
      const d = frame.contentDocument;
      // Until the new document exists, the frame still holds the blank or the previous one.
      if (!d || d === shown.current || d.URL !== "about:srcdoc" || d.readyState === "loading") return false;
      shown.current = d;
      cancelAnimationFrame(poll);
      clearTimeout(fallback);
      restoreBody(d);
      if (forced) forceLight(d);
      // Only a look the user chose changes the mail's colours.
      const canvas = parseColor(theme.canvas);
      if (chosen && canvas) fitColors(d, theme.dark, canvas);
      looked.current?.(looksDark(d));
      const measure = () => setHeight(Math.max(60, d.documentElement.scrollHeight));
      void imagesLoaded(d, 2000).then(() => {
        if (!alive) return;
        measure();
        ready.current?.();
      });
      observer?.disconnect();
      // Images that arrive later grow the mail.
      observer = new ResizeObserver(measure);
      observer.observe(d.documentElement);
      d.addEventListener("click", (e) => {
        const a = (e.target as Element | null)?.closest?.("a");
        if (!a) return;
        e.preventDefault();
        const href = a.getAttribute("href");
        if (href) handleLink(href);
      });
      // Keys pressed after a click into the mail stay in its frame.
      d.addEventListener("keydown", (e) => {
        if (isUndoKey(e)) window.dispatchEvent(new KeyboardEvent("keydown", e));
      });
      return true;
    };
    // The load event waits for every image, the parsed text is there much earlier.
    const check = () => {
      if (!attach()) poll = requestAnimationFrame(check);
    };
    check();
    // Animation frames pause while the window is hidden, the load event still comes.
    frame.addEventListener("load", attach);
    return () => {
      alive = false;
      cancelAnimationFrame(poll);
      clearTimeout(fallback);
      frame.removeEventListener("load", attach);
      observer?.disconnect();
    };
  }, [doc, theme, forced, chosen]);

  return (
    <iframe
      // The colours are changed in the loaded document, so another look starts from a fresh one.
      key={chosen ?? "sent"}
      ref={ref}
      title="message"
      sandbox="allow-same-origin allow-top-navigation-to-custom-protocols"
      srcDoc={doc}
      style={{ height, background: theme.canvas }}
      className="block w-full rounded-md bg-[var(--mail-bg)]"
    />
  );
}

function TextLine({ line }: { line: string }) {
  const parts = useMemo(() => linkify(line), [line]);
  return (
    <div className={line.trimStart().startsWith(">") ? "text-muted" : undefined}>
      {parts.map((p, i) =>
        p.href ? (
          <a
            key={i}
            href={p.href}
            onClick={(e) => {
              e.preventDefault();
              handleLink(p.href!);
            }}
            className="text-accent underline-offset-2 hover:underline"
          >
            {p.text}
          </a>
        ) : (
          <span key={i}>{p.text}</span>
        ),
      )}
      {line === "" && <>&nbsp;</>}
    </div>
  );
}

/** Plain-text mail with clickable links; quoted lines are dimmed. `light` shows it on white. */
export function TextBody({ text, light = false }: { text: string; light?: boolean }) {
  const lines = useMemo(() => text.replace(/\r\n/g, "\n").trimEnd().split("\n"), [text]);
  return (
    <div
      className={cn(
        "selectable whitespace-pre-wrap break-words px-1 text-[14px] leading-relaxed",
        light && "rounded-md bg-white px-5 py-4 text-[#1c1917] [&_.text-muted]:text-[#655d55] [&_a]:text-[#b45309]",
      )}
    >
      {lines.map((l, i) => (
        <TextLine key={i} line={l} />
      ))}
    </div>
  );
}
