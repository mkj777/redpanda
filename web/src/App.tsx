import { Dialog } from "@base-ui/react/dialog";
import { ActionIcon } from "./ActionIcon";
import { Hero } from "./Hero";
import { LATEST, REPO, useInstallers, usePlatform } from "./releases";

function GitHubMark() {
  return <img className="github-mark" src="/github-mark.svg" width={18} height={18} alt="" />;
}

function Brand() {
  return <a className="brand inline-flex items-center gap-2" href="#top"><img src="/icon.svg" width={28} height={28} alt="" />redpanda</a>;
}

function ProductPreview() {
  return (
    <section className="product shell" id="inbox" aria-labelledby="product-title">
      <Dialog.Root>
        <figure className="product-figure">
          <picture>
            <source media="(max-width: 700px)" srcSet="/redpanda-inbox-phone.webp" width={768} height={1000} />
            <img
              src="/redpanda-inbox-small.webp"
              srcSet="/redpanda-inbox-small.webp 1280w, /redpanda-inbox.webp 2560w"
              sizes="(max-width: 1010px) calc(100vw - 74px), min(100vw - 112px, 1240px)"
              width={1280}
              height={820}
              alt="The redpanda inbox window with sample mail in light and dark mode"
            />
          </picture>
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
      <div className="section-lead">
        <h2 id="product-title">All your mail,<br />side by side.</h2>
        <p>See every account together or one at a time. Unread and starred mail from all of them has a view of its own.</p>
      </div>
    </section>
  );
}

function Features() {
  return (
    <section className="features shell" aria-label="Features">
      <article className="feature feature-claude">
        <div className="feature-text">
          <h3>Let Claude help with your mail.</h3>
          <p>Switch on the built-in MCP server, and Claude Code or Claude Desktop can search, read, draft and send. It stays off until you want it.</p>
        </div>
        <picture>
          <source media="(max-width: 700px)" srcSet="/feature-claude-phone.webp" width={368} height={440} />
          <img src="/feature-claude.webp" width={560} height={489} loading="lazy" decoding="async" alt="The list of what Claude can do, with a label on each tool for reading, writing drafts or sending" />
        </picture>
      </article>
      <article className="feature feature-search">
        <div className="feature-text">
          <h3>Find it offline.</h3>
          <p>Search message text and attachment names instantly, even without a connection.</p>
        </div>
        <img src="/feature-search.webp" width={760} height={460} loading="lazy" decoding="async" alt="Searching for Copenhagen shows three mails, one of them open" />
      </article>
      <article className="feature feature-newsletters">
        <div className="feature-text">
          <h3>Leave the list.</h3>
          <p>See your newsletters in one place and unsubscribe in a click.</p>
        </div>
        <img src="/feature-newsletters.webp" width={384} height={460} loading="lazy" decoding="async" alt="Newsletter senders with their number of emails and an unsubscribe button" />
      </article>
      <dl className="feature-list">
        <div><dt>Sign in your way.</dt><dd>Use Google or Microsoft in your browser, or let redpanda find the server settings of any other provider.</dd></div>
        <div><dt>Keep mail private.</dt><dd>No telemetry. Email HTML is sanitized and remote images stay blocked until you allow them.</dd></div>
      </dl>
    </section>
  );
}

export function App() {
  const installers = useInstallers();
  const platform = usePlatform();
  const mainHref = (platform ? installers[platform] : undefined) ?? LATEST;
  const mainLabel = platform === "mac" ? "Download for macOS" : platform === "windows" ? "Download for Windows" : "Download redpanda";

  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <main id="main">
        <Hero
          actions={
            <>
              <a className="primary-link icon-control inline-flex items-center gap-2" href={mainHref} data-testid="download">
                {mainLabel}<ActionIcon name="download" />
              </a>
              <a className="hero-source" href={REPO} aria-label="GitHub">
                <GitHubMark /> <span className="hero-source-label">GitHub</span>
              </a>
            </>
          }
        />
        <ProductPreview />
        <Features />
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
              <p>The Windows installer isn't code-signed yet, so SmartScreen may warn you. Choose <strong>More info</strong>, then <strong>Run anyway</strong>.</p>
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
