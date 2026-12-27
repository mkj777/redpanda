import { Dialog } from "@base-ui/react/dialog";
import { MailScene, Postmark } from "./Postmark";
import { desktopPlatform, LATEST, REPO, useInstallers } from "./releases";

function Icon({ name }: { name: "down" | "external" | "expand" | "close" }) {
  const paths = {
    down: "M12 4v15m-5-5 5 5 5-5",
    external: "M6 18 18 6M8 6h10v10",
    expand: "M9 5H5v4m10-4h4v4M5 15v4h4m10-4v4h-4",
    close: "m6 6 12 12M18 6 6 18",
  };
  return <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>;
}

function Brand() {
  return <a className="brand inline-flex items-center gap-2" href="#top"><img src="/redpanda.png" width={34} height={34} alt="" />redpanda</a>;
}

const features = [
  ["Find it offline.", "Search message text and attachment names instantly, even without a connection."],
  ["Keep mail private.", "No telemetry. Email HTML is sanitized and remote images stay blocked until you allow them."],
  ["Leave the list.", "See your newsletter subscriptions in one place and unsubscribe in a click."],
  ["Connect your tools.", "An optional MCP server lets Claude Code or Claude Desktop read and send mail."],
];

function ProductPreview() {
  return (
    <section className="product shell" aria-labelledby="product-title">
      <div className="section-lead">
        <h2 id="product-title">A quieter inbox.</h2>
        <p>Sign in with Google or Microsoft in your browser, or connect another IMAP account. redpanda can find the server settings for you.</p>
      </div>
      <Dialog.Root>
        <figure className="product-figure">
          <img src="/redpanda-inbox.webp" width={1280} height={820} alt="The redpanda inbox window with sample mail in light and dark mode" loading="lazy" decoding="async" />
          <figcaption className="flex items-center justify-between gap-3">
            <span>Light and dark mode</span>
            <Dialog.Trigger className="text-link inline-flex items-center gap-2">Enlarge preview <Icon name="expand" /></Dialog.Trigger>
          </figcaption>
        </figure>
        <Dialog.Portal>
          <Dialog.Backdrop className="preview-backdrop" />
          <Dialog.Popup className="preview-popup">
            <div className="preview-bar">
              <Dialog.Title>redpanda inbox</Dialog.Title>
              <Dialog.Close className="preview-close text-link" aria-label="Close preview"><Icon name="close" /></Dialog.Close>
            </div>
            <Dialog.Description className="sr-only">Sample mail in light and dark mode.</Dialog.Description>
            <div className="preview-image" tabIndex={0} role="region" aria-label="Scrollable inbox preview">
              <img src="/redpanda-inbox.webp" width={1280} height={820} alt="The redpanda inbox window, enlarged" />
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>
      <dl className="feature-list">
        {features.map(([title, detail]) => <div key={title}><dt>{title}</dt><dd>{detail}</dd></div>)}
      </dl>
    </section>
  );
}

export function App() {
  const installers = useInstallers();
  const platform = desktopPlatform(navigator);
  const mainHref = (platform ? installers[platform] : undefined) ?? LATEST;
  const mainLabel = platform === "mac" ? "Download for macOS" : platform === "windows" ? "Download for Windows" : "Download redpanda";

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <header className="shell site-header flex items-center justify-between" id="top">
        <Brand />
        <nav className="flex items-center" aria-label="Main navigation">
          <a className="text-link" href={REPO}>GitHub <Icon name="external" /></a>
          <a className="text-link" href="#download-options">Download <Icon name="down" /></a>
        </nav>
      </header>
      <main id="main">
        <section className="shell hero" aria-labelledby="hero-title">
          <div className="hero-content">
            <p className="eyebrow">Mail for Windows &amp; macOS</p>
            <h1 id="hero-title">redpanda</h1>
            <p className="hero-description">A quiet desktop mail client for Gmail, Outlook and any IMAP mailbox.</p>
            <a className="primary-link inline-flex items-center gap-3" href={mainHref} data-testid="download">
              {mainLabel}<Icon name="down" />
            </a>
          </div>
          <Postmark />
          <a className="hero-next text-link inline-flex items-center gap-2" href="#inbox">See the inbox <Icon name="down" /></a>
        </section>
        <MailScene />
        <ProductPreview />
        <section className="get-app" id="download-options" aria-labelledby="download-title">
          <div className="shell download-layout">
            <div>
              <img src="/redpanda.png" width={68} height={68} alt="" loading="lazy" />
              <h2 id="download-title">Get redpanda.</h2>
            </div>
            <div className="download-options">
              <a className="platform-link" href={installers.windows ?? LATEST}>
                <span><strong>Windows</strong><small>Windows 10 or 11, x64</small></span><Icon name="down" />
              </a>
              <a className="platform-link" href={installers.mac ?? LATEST}>
                <span><strong>macOS</strong><small>macOS 11 or newer, Apple Silicon and Intel</small></span><Icon name="down" />
              </a>
              <p>Windows SmartScreen may show a warning when you open the installer.</p>
            </div>
          </div>
        </section>
      </main>
      <footer className="shell site-footer flex items-center justify-between gap-4">
        <Brand />
        <a className="text-link inline-flex items-center gap-2" href={REPO}>Source on GitHub <Icon name="external" /></a>
      </footer>
    </>
  );
}
