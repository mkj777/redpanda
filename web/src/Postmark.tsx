import { useEffect, useRef } from "react";

export function Stamp() {
  return (
    <div className="stamp" aria-hidden="true">
      <div className="stamp-face">
        <img src="/redpanda-large.png" width={512} height={512} alt="" />
      </div>
    </div>
  );
}

export function Postmark() {
  return (
    <div className="postmark-art" aria-hidden="true">
      <div className="hero-envelope">
        <div className="envelope-fold" />
        <svg className="envelope-seams" viewBox="0 0 544 324" fill="none" preserveAspectRatio="none">
          <path d="M1 323 166 171M543 323 378 171" />
        </svg>
        <div className="address-lines"><i /><i /><i /></div>
      </div>
      <Stamp />
      <svg className="postmark-ink" viewBox="0 0 440 180" fill="none">
        <circle cx="87" cy="90" r="77" />
        <circle cx="87" cy="90" r="66" strokeDasharray="2 4" />
        <path d="M31 90h23m66 0h23m-56-29v58m-29-29h58" />
        {[0, 1, 2, 3, 4].map((line) => (
          <path key={line} transform={`translate(0 ${line * 17})`} d="M161 57c43-25 57-25 97 0s58 25 99 0 56-23 81-9" />
        ))}
      </svg>
    </div>
  );
}

const letters = ["Gmail", "Outlook", "IMAP"];
const ramp = (progress: number, start: number, end: number) => {
  const t = Math.max(0, Math.min(1, (progress - start) / (end - start)));
  return t * t * (3 - 2 * t);
};

export function MailScene() {
  const scene = useRef<HTMLElement>(null);
  const stage = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const section = scene.current!;
    const sticky = stage.current!;
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    let frame = 0;
    let previous = -1;

    const draw = () => {
      frame = 0;
      const rect = section.getBoundingClientRect();
      const distance = Math.max(1, rect.height - sticky.clientHeight);
      const progress = Math.max(0, Math.min(1, -rect.top / distance));
      if (progress === previous) return;
      previous = progress;

      const properties = {
        "--arrival-one": ramp(progress, 0.02, 0.48),
        "--arrival-two": ramp(progress, 0.09, 0.51),
        "--arrival-three": ramp(progress, 0.16, 0.54),
        "--slot": ramp(progress, 0.41, 0.6),
        "--open": ramp(progress, 0.54, 0.74),
        "--reveal": ramp(progress, 0.65, 0.94),
        "--progress": progress,
      };
      for (const [name, value] of Object.entries(properties)) sticky.style.setProperty(name, String(value));
    };

    const schedule = () => {
      if (!motion.matches && !frame) frame = requestAnimationFrame(draw);
    };
    const syncMotion = () => {
      if (motion.matches) {
        cancelAnimationFrame(frame);
        frame = 0;
        previous = -1;
        sticky.removeAttribute("style");
      } else {
        schedule();
      }
    };

    window.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    motion.addEventListener("change", syncMotion);
    syncMotion();
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      motion.removeEventListener("change", syncMotion);
    };
  }, []);

  return (
    <section className="mail-scene" id="inbox" data-testid="scroll-scene" ref={scene} aria-labelledby="inbox-title">
      <div className="mail-stage" data-testid="scroll-stage" ref={stage}>
        <div className="shell stage-layout">
          <div className="stage-copy">
            <h2 id="inbox-title">All your mail.<br />One window.</h2>
            <p>Bring Gmail, Outlook and any IMAP mailbox together in a unified inbox, with unread and starred views across accounts.</p>
          </div>
          <div className="dispatch" aria-hidden="true">
            <div className="dispatch-frame" />
            <div className="dispatch-back" />
            <div className="dispatch-flap" />
            {letters.map((name, index) => (
              <div className={`dispatch-letter letter-${index + 1}`} key={name}>
                <span>{name}</span><i /><i /><i />
              </div>
            ))}
            <div className="dispatch-pocket">
              <Stamp />
            </div>
            <div className="dispatch-window">
              <img src="/redpanda-inbox.webp" width={1280} height={820} alt="" loading="lazy" decoding="async" />
            </div>
          </div>
          <div className="scene-progress" aria-hidden="true"><i /></div>
        </div>
      </div>
    </section>
  );
}
