import { ActionIcon } from "./ActionIcon";
import { Brand, GitHubMark } from "./App";
import { LATEST, REPO } from "./releases";

/** The page /claude-mcp: what the MCP server does and how to switch it on. */
export function ClaudeMcp() {
  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <header className="shell site-footer flex items-center justify-between gap-4">
        <Brand href="/" />
        <a className="text-link" href={REPO}><GitHubMark /> GitHub</a>
      </header>
      <main id="main" className="guide shell">
        <div className="section-lead">
          <h1>A mail client with MCP for Claude.</h1>
          <p>redpanda has an MCP server built in. Claude Code and Claude Desktop can work with the mail of all your accounts.</p>
        </div>
        <section className="features" aria-label="What Claude can do">
          <article className="feature feature-claude">
            <div className="feature-text">
              <h2>What Claude can do.</h2>
              <p>Search and read mail and whole conversations, open attachments, write drafts and send. It can't delete, move or archive your mail, and reading doesn't mark anything as read.</p>
            </div>
            <picture>
              <source media="(max-width: 700px)" srcSet="/feature-claude-phone.webp" width={368} height={440} />
              <img src="/feature-claude.webp" width={560} height={489} alt="The list of what Claude can do, with a label on each tool for reading, writing drafts or sending" />
            </picture>
          </article>
        </section>
        <section aria-labelledby="setup-title">
          <h2 id="setup-title">Set it up.</h2>
          <ol className="feature-list">
            <li><h3>Switch it on.</h3><p>In redpanda, open Settings, then Claude Access, and allow access. It is off until you do.</p></li>
            <li><h3>Connect Claude Code.</h3><p>Choose "Add to Claude Code", start a new session and check with <code>/mcp</code> that redpanda is connected.</p></li>
            <li><h3>Or Claude Desktop.</h3><p>Choose "Add to Claude Desktop" and restart Claude Desktop. It starts redpanda in the background when it isn't running.</p></li>
          </ol>
        </section>
        <section aria-labelledby="ask-title">
          <h2 id="ask-title">Then just ask.</h2>
          <ul className="feature-list">
            <li><h3>Catch up.</h3><p>"What came in since yesterday that needs an answer from me?"</p></li>
            <li><h3>Find something.</h3><p>"Find the invoice for the hotel in Copenhagen and tell me when it is due."</p></li>
            <li><h3>Prepare a reply.</h3><p>"Draft an answer to Jonas that Thursday works, and leave it in my drafts."</p></li>
          </ul>
        </section>
        <section aria-labelledby="safe-title">
          <h2 id="safe-title">You stay in charge.</h2>
          <ul className="feature-list">
            <li><h3>Only on your computer.</h3><p>The server can't be reached from other devices, needs its own key and only runs while redpanda does.</p></li>
            <li><h3>Passwords stay inside.</h3><p>Claude never sees a password or sign-in. What it reads is processed by Anthropic, like the rest of your conversation.</p></li>
            <li><h3>Look before it sends.</h3><p>Claude asks before it uses a tool you haven't allowed for good. Keep sending on asking, so you see every mail before it goes out.</p></li>
          </ul>
        </section>
        <a className="primary-link icon-control inline-flex items-center gap-2" href={LATEST}>Download redpanda<ActionIcon name="download" /></a>
      </main>
      <footer className="shell site-footer flex items-center justify-between gap-4">
        <Brand href="/" />
        <a className="text-link" href={REPO}><GitHubMark /> Source on GitHub</a>
      </footer>
    </>
  );
}
