import { useEffect, useRef, type ReactNode } from "react";

export function Hero({ download, next }: { download: ReactNode; next: ReactNode }) {
  const scene = useRef<HTMLElement>(null);
  const stage = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const section = scene.current!;
    const sticky = stage.current!;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    let frame = 0;
    let previous = -1;

    function draw() {
      frame = 0;
      const rect = section.getBoundingClientRect();
      const distance = Math.max(1, rect.height - sticky.offsetHeight);
      const position = Math.max(0, Math.min(1, -rect.top / distance));
      if (position === previous) return;
      previous = position;
      sticky.style.setProperty("--scroll", String(position));
    }

    function schedule() {
      if (!reduced.matches && !frame) frame = requestAnimationFrame(draw);
    }

    function updateMotion() {
      if (!reduced.matches) {
        schedule();
        return;
      }
      cancelAnimationFrame(frame);
      frame = 0;
      previous = -1;
      sticky.style.removeProperty("--scroll");
    }

    window.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    reduced.addEventListener("change", updateMotion);
    updateMotion();
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      reduced.removeEventListener("change", updateMotion);
    };
  }, []);

  return (
    <section className="hero-scene" data-testid="scroll-scene" ref={scene} aria-labelledby="hero-title">
      <div className="hero-stage" data-testid="scroll-stage" ref={stage}>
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
          {download}
        </div>
        {next}
      </div>
    </section>
  );
}
