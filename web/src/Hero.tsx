import { useEffect, useRef, type MouseEvent, type ReactNode } from "react";
import { ActionIcon } from "./ActionIcon";

const scrollKeys = new Set(["ArrowDown", "ArrowUp", "PageDown", "PageUp", "Home", "End", " ", "Tab", "Escape"]);
const inboxScrollDuration = 1100;

export function Hero({ actions }: { actions: ReactNode }) {
  const activeScroll = useRef<AbortController | null>(null);

  useEffect(() => () => activeScroll.current?.abort(), []);

  function exploreInbox(event: MouseEvent<HTMLAnchorElement>) {
    if (event.defaultPrevented || event.button !== 0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;

    const inbox = document.getElementById("inbox");
    const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
    if (!inbox || reducedMotion.matches) return;

    event.preventDefault();
    activeScroll.current?.abort();
    const scroll = new AbortController();
    activeScroll.current = scroll;
    const { signal } = scroll;
    const stop = () => scroll.abort();
    const from = window.scrollY;
    const to = from + inbox.getBoundingClientRect().top;
    const started = performance.now();
    let frame = 0;

    // Keep fragment navigation and the browser's Back position without jumping to the target.
    if (window.location.hash !== "#inbox") window.history.pushState(null, "", "#inbox");
    for (const input of ["wheel", "pointerdown", "touchstart", "popstate"]) {
      window.addEventListener(input, stop, { passive: true, signal });
    }
    window.addEventListener("keydown", (key) => {
      if (scrollKeys.has(key.key)) stop();
    }, { signal });
    reducedMotion.addEventListener("change", stop, { signal });
    signal.addEventListener("abort", () => cancelAnimationFrame(frame), { once: true });

    function advance(now: number) {
      const progress = Math.max(0, Math.min(1, (now - started) / inboxScrollDuration));
      const eased = (1 - Math.cos(Math.PI * progress)) / 2;
      window.scrollTo({ top: from + (to - from) * eased, behavior: "instant" });
      if (progress < 1) {
        frame = requestAnimationFrame(advance);
      } else {
        stop();
        inbox?.focus({ preventScroll: true });
      }
    }
    frame = requestAnimationFrame(advance);
  }

  return (
    <section className="hero" id="top" aria-labelledby="hero-title">
      <div className="hero-art" aria-hidden="true">
        <picture className="hero-photo">
          <source media="(max-width: 700px) and (orientation: portrait)" srcSet="/dusk-portrait.webp" />
          <img src="/dusk.webp" width={1536} height={1024} alt="" fetchPriority="high" />
        </picture>
        <div className="hero-light" />
      </div>
      <div className="hero-copy">
        <img className="hero-icon" src="/icon.svg" width={112} height={112} alt="" />
        <h1 id="hero-title">redpanda</h1>
        <p>A quiet mail client for all your accounts.</p>
        <div className="hero-actions" role="group" aria-label="Download and source">
          {actions}
        </div>
      </div>
      <a className="hero-next text-link icon-control" href="#inbox" onClick={exploreInbox}>
        Explore the inbox <ActionIcon name="inbox" />
      </a>
    </section>
  );
}
