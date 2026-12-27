import { Dialog } from "@base-ui/react/dialog";
import { ActionIcon } from "./ActionIcon";
import { Hero } from "./Hero";
import { desktopPlatform, LATEST, REPO, useInstallers } from "./releases";

function GitHubMark() {
  return <img className="github-mark" src="/github-mark.svg" width={18} height={18} alt="" />;
}

function Brand() {
  return <a className="brand inline-flex items-center gap-2" href="#top"><img src="/icon.svg" width={28} height={28} alt="" />redpanda</a>;
}

const features = [
  ["Find it offline.", "Search message text and attachment names instantly, even without a connection."],
  ["Keep mail private.", "No telemetry. Email HTML is sanitized and remote images stay blocked until you allow them."],
  ["Leave the list.", "See your newsletter subscriptions in one place and unsubscribe in a click."],
  ["Connect your tools.", "An optional MCP server lets Claude Code or Claude Desktop read and send mail."],
];

function ProductPreview() {
  return (
    <section className="product shell" id="inbox" aria-labelledby="product-title">
      <div className="section-lead">
        <h2 id="product-title">All your mail.<br />One window.</h2>
        <p>Bring Gmail, Outlook and any IMAP mailbox into a unified inbox, with unread and starred views across accounts.</p>
      </div>
      <Dialog.Root>
        <figure className="product-figure">
          <img src="/redpanda-inbox.webp" width={1280} height={820} alt="The redpanda inbox window with sample mail in light and dark mode" loading="lazy" decoding="async" />
          <figcaption className="flex items-center justify-between gap-3">
            <span>Light and dark mode</span>
            <Dialog.Trigger className="text-link icon-control">Enlarge preview <ActionIcon name="preview" /></Dialog.Trigger>
          </figcaption>
        </figure>
        <Dialog.Portal>
          <Dialog.Backdrop className="preview-backdrop" />
          <Dialog.Popup className="preview-popup">
            <div className="preview-bar">
              <Dialog.Title>redpanda inbox</Dialog.Title>
              <Dialog.Close className="preview-close text-link icon-control" aria-label="Close preview"><ActionIcon name="close" /></Dialog.Close>
            </div>
            <Dialog.Description className="sr-only">Sample mail in light and dark mode.</Dialog.Description>
            <div className="preview-image" tabIndex={0} role="region" aria-label="Scrollable inbox preview">
              <img src="/redpanda-inbox.webp" width={1280} height={820} alt="The redpanda inbox window, enlarged" />
            </div>
          </Dialog.Popup>
        </Dialog.Portal>
      </Dialog.Root>
      <dl className="feature-list">
        <div><dt>Connect your accounts.</dt><dd>Sign in with Google or Microsoft in your browser, or let redpanda find your IMAP server settings.</dd></div>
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
          <a className="text-link site-github" href={REPO} aria-label="GitHub">
            <GitHubMark /> <span className="site-github-label">GitHub</span>
          </a>
          <a className="text-link icon-control" href="#download-options">Download <ActionIcon name="download" /></a>
        </nav>
      </header>
      <main id="main">
        <Hero
          download={
            <a className="primary-link icon-control inline-flex items-center gap-2" href={mainHref} data-testid="download">
              {mainLabel}<ActionIcon name="download" />
            </a>
          }
          next={<a className="hero-next text-link icon-control" href="#inbox">Explore the inbox <ActionIcon name="inbox" /></a>}
        />
        <ProductPreview />
        <section className="get-app" id="download-options" aria-labelledby="download-title">
          <div className="shell download-layout">
            <div>
              <h2 id="download-title">Get redpanda.</h2>
            </div>
            <div className="download-options">
              <a className="platform-link icon-control" href={installers.windows ?? LATEST}>
                <span><strong>Windows</strong><small>Windows 10 or 11, x64</small></span><ActionIcon name="download" />
              </a>
              <a className="platform-link icon-control" href={installers.mac ?? LATEST}>
                <span><strong>macOS</strong><small>macOS 11 or newer, Apple Silicon and Intel</small></span><ActionIcon name="download" />
              </a>
              <p>Windows SmartScreen may show a warning when you open the installer.</p>
            </div>
          </div>
        </section>
      </main>
      <footer className="shell site-footer flex items-center justify-between gap-4">
        <Brand />
        <a className="text-link" href={REPO}><GitHubMark /> Source on GitHub</a>
      </footer>
    </>
  );
}
