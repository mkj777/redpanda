import type { ReactNode } from "react";

export function Hero({ actions }: { actions: ReactNode }) {
  return (
    <section className="hero" id="top" aria-labelledby="hero-title">
      <div className="hero-art" aria-hidden="true">
        <picture className="hero-photo">
          <source media="(max-width: 700px) and (orientation: portrait)" srcSet="/dusk-portrait.webp" />
          <img src="/dusk-1920.webp" srcSet="/dusk-1920.webp 1920w, /dusk.webp 3840w" sizes="104vw" width={3840} height={2160} alt="" fetchPriority="high" />
        </picture>
        <div className="hero-light" />
      </div>
      <div className="hero-copy">
        <img className="hero-icon" src="/icon.svg" width={112} height={112} alt="" />
        <h1 id="hero-title">redpanda</h1>
        <p>Gmail, Outlook and IMAP in one quiet window.</p>
        <div className="hero-actions" role="group" aria-label="Download and source">
          {actions}
        </div>
        <p className="hero-note">Free and open source. No telemetry.</p>
      </div>
    </section>
  );
}
