# Architecture

```
React UI (Vite, TS) --invoke/events--> Tauri commands (Rust)
                                         |-- accounts/   autodiscovery, OAuth, credentials
                                         |-- sync/       per-account IMAP sync task + IDLE
                                         |-- store/      SQLite (rusqlite, FTS5)
                                         |-- send/       SMTP via lettre
                                         `-- mime/       parse (mail-parser), sanitize (ammonia)
```

The frontend never talks to a mail server. It reads data through Tauri commands that query SQLite, and it triggers work (sync, actions, sending) through commands. The Rust side emits events so the UI knows when to refetch:

| Event | Payload | Meaning |
|---|---|---|
| `mail:changed` | `{ accountId, folderId? }` | Messages or folders of an account changed in the DB |
| `sync:status` | `{ accountId, state, error? }` | `idle`, `syncing`, `error`, `auth_required` |
| `ui:visible` | `true` or `false` | The window was brought back from or put into the notification area |

## Modules (`src-tauri/src`)

### `accounts/`

- `providers.rs`: built-in table of well-known providers (hosts, ports, auth type, hints, whether the server stores sent mail itself).
- `discovery.rs`: resolves server settings from an email address. The chain stops at the first hit: provider table, MX classification (Google Workspace, Microsoft 365), Mozilla ISPDB / autoconfig XML, RFC 6186 SRV records, `imap.`/`smtp.` guessing with a TLS probe. The manual form is the last fallback.
- `oauth.rs`: authorization code flow with PKCE in the system browser. A loopback listener on `127.0.0.1:<random port>` receives the redirect. Tokens are refreshed before every IMAP/SMTP login. Client IDs come from environment variables, `%APPDATA%\redpanda\oauth.json` or, in release builds, from CI secrets compiled in with `option_env!` (see ADR 0004). They are never in the repository. A Microsoft ID typed in the wizard is stored with the account's encrypted tokens and signs in through the organization's own endpoint. Accounts of an organization log in to IMAP and SMTP with their sign-in name, which can differ from the address.
- `aliases.rs`: reads the "Send mail as" addresses of Gmail accounts from the Gmail API after a full sync, at most once an hour (see ADR 0007).
- `secrets.rs`: a random 256-bit key lives in the Windows Credential Manager. Passwords and tokens are encrypted with ChaCha20-Poly1305 and stored in SQLite (see ADR 0002).

### `store/`

SQLite in the app data directory with versioned migrations (`store/migrations/NNNN_*.sql`, tracked via `PRAGMA user_version`).

One connection writes (`Db::with`), a few more only read (`Db::read`). In WAL mode neither waits for the other, so a list opens at once while a sync stores its mail. Statements stay compiled per connection. A sync stores in small steps and lets a waiting click go first (`with_low_priority`).

`list.rs` reads the rows of every list. It walks the messages of the view in order of date along an index per folder, looks up only the conversations it meets, and stops once the page is full, so a list costs the same in a mailbox of any size. A test holds it against one plain query over everything. The next page starts after the last row (`Place`), not at a row number.

| Table | Content |
|---|---|
| `accounts` | email, display name, provider, auth type, IMAP/SMTP settings, color |
| `folders` | path, role, UIDVALIDITY, UIDNEXT, HIGHESTMODSEQ, unread count |
| `messages` | envelope data, flags, thread key, preview, size, unsubscribe options |
| `bodies` | plain text, sanitized HTML, attachment metadata |
| `messages_fts` | FTS5 index over subject, from, to, preview, body text and attachment names |
| `secrets` | encrypted credentials per account |
| `aliases` | further addresses an account may send from |
| `drafts` | locally autosaved drafts, with the address they go out from |
| `unsubscribed` | newsletter senders the user left, per account |
| `downloads` | the last 20 attachments saved to the Downloads folder, for the download list |

### `sync/`

- One supervisor task per account, restarted with exponential backoff on errors.
- Initial sync fetches the newest 500 messages per folder (the header fields redpanda reads plus a short preview), the first 50 on their own so a list shows at once. After every full sync the background worker loads the headers of older mail in batches of 1000, without previews, until every visible folder is complete, so lists and search cover the whole mailbox. UIDs do not follow dates in every mailbox, so a window of the highest UIDs can miss recent mail. Scrolling past the end of a list still loads older mail on demand. Once the headers are in, the same worker loads the text of every message for search, which also brings the previews of older mail, see [ADR 0011](adr/0011-full-text-search.md).
- A full sync first compares numbers: with CONDSTORE, a folder whose UIDVALIDITY, UIDNEXT, HIGHESTMODSEQ, message and unread count are those of the last sync is left alone. Servers with LIST-STATUS send these for all folders in one answer, others get a STATUS per folder.
- Any other folder is opened: new UIDs are fetched and announced right away, then changed flags. With CONDSTORE that is `CHANGEDSINCE`; without it redpanda asks which mails are unread, starred and answered and reads the flags only where that differs from what is stored. The list of all UIDs is only compared when the number of messages says that some are gone, after a failed move or deletion that could not be taken back, and once an hour in any case, to repair what an earlier sync missed.
- A dedicated connection IDLEs on INBOX and syncs it once every time it (re)connects, so mail that arrived while it was down shows up too. News starts a sync at once, and a second one 15 seconds later. Mail the user has just moved or deleted is still on the server for a moment; `Actions::removed` keeps such a sync from taking it for new mail. Other folders are polled every 5 minutes and when opened.
- Each account has four IMAP connections: one for user actions and opening mail, one for the background sync, one that IDLEs, and one for searches on the server, so typing a search never holds up opening a mail.
- All IMAP connections use TCP keepalive (first probe after 60 s), so one the network dropped silently fails within about 90 seconds and reconnects, instead of an IDLE that stops hearing of new mail.
- Actions (read, star, move, delete, archive) are applied to the DB first, then sent to the server. Flags a sync read while a mail was being marked or starred are left out, since they may be older than what is stored; the next sync reads them again.
- Undo (`undo.rs`, `sync/moves.rs`): every action on mail returns a number, and `undo` takes that action back. Flags go back on exactly the mails that changed. A move the server has not heard of is called off; otherwise the mail is listed in its old folder at once and `Job::BringBack` moves it there on the server, by the UID the server reported (COPYUID) or, without UIDPLUS, by looking for it among the newest of the folder. Until the mail has its new UID, `Returning` keeps a sync from dropping it or storing it twice, and later actions are led from the old UID to the new one. Mail deleted from the trash cannot be brought back and is not offered. The numbers live in memory, so nothing can be undone after a restart.
- A conversation row stands for the mails of the conversation that its view covers: those of one folder in a folder, across folders in Starred and Unread. Marking a row as read or unread and removing its star apply to exactly those (`row_messages`); a new star goes on the row's newest mail only. Archive, move, spam and delete stay in the folder of the row's newest mail.
- Folders synced before the unsubscribe column existed read the list headers of their stored messages once (`HEADER.FIELDS`).

### `mime/`

- `parse.rs`: turns raw RFC 5322 messages into text, HTML and attachments (mail-parser), builds previews and thread keys. Attachment names go through `safe_file_name` before anything is written to disk.
- `visible.rs`: leaves text out that the HTML hides (`display: none`, font size zero, a box without height and the like, on the element or in a style sheet), so previews, search and MCP get what the opened mail shows.
- `sanitize.rs`: ammonia allow list, inlines `cid:` images as data URLs, blocks remote images unless allowed.

### `send/`

- `compose.rs`: builds the outgoing message (reply headers, quoting, attachments). The sender is the account's own address or one of its aliases, checked against the `aliases` table before sending.
- `smtp.rs`: delivery through lettre with password or XOAUTH2, then IMAP APPEND to Sent unless the provider stores sent mail itself.

### `unsubscribe.rs`

Reads `List-Unsubscribe` and `List-Unsubscribe-Post` during sync and unsubscribes by one-click POST, by mail or through the sender's page, see [ADR 0006](adr/0006-unsubscribe.md).

### Downloads and dragging out

`download_attachment` saves into the Downloads folder under a free name and lists it in `downloads`. `drag_attachment` and `drag_download` run a native file drag (the `drag` crate) on the main thread, see [ADR 0012](adr/0012-downloads-and-drag-out.md).

### `titlebar.rs`

The window has no native frame (`decorations: false`); the page draws the title bar. Snap layouts need a native child window over the maximize button, see [ADR 0005](adr/0005-custom-title-bar.md).

## Frontend (`src`)

- `lib/ipc.ts`: typed wrappers around `invoke` and `listen`.
- `stores/`: Zustand stores for accounts, folders, messages and UI state. Marking, starring, moving and deleting show at once (`change` in `mail.ts`); the backend then makes the changes in the same order, and a failed one goes back.
- `lib/undo.ts`: the order of the user's actions and what was open and selected, for Ctrl+Z and the button in the toasts.
- `lib/refresh.ts`: refreshes the lists after `mail:changed`, at once for the first change and then at most every 250 ms while they keep coming. Only changes that can show in the open list reload it, and nothing is reloaded while the window is hidden (`ui:visible`).
- `components/`: TitleBar with the download list (Downloads), Sidebar, MessageList (virtualized) with its right-click menu (MessageMenu), ReadingPane, Subscriptions (newsletter senders), Unsubscribe (confirmation dialog), Composer, AccountWizard, Settings.
- `i18n/`: `en.json` and `de.json` with identical keys.

## HTML safety

Mail HTML is sanitized in Rust and rendered in an `<iframe sandbox srcdoc>` without `allow-scripts`, with a CSP that only allows inline styles and `data:` images (plus `https:` images after the user allows remote content). Links are intercepted and opened in the system browser.

## Claude Code and Claude Desktop (MCP)

redpanda can serve as an MCP server, so Claude Code reads and writes mail for you from every account you signed in to, without ever seeing a password or token.

1. In redpanda open Settings, Claude Code, and switch on "Allow access for Claude Code".
2. Click "Add to Claude Code". Without the `claude` command on your PATH, copy the command and run it in a terminal.
3. Start a new Claude Code session and check with `/mcp` that redpanda is connected.

For Claude Desktop, click "Add to Claude Desktop" in the same place and restart Claude Desktop. It then starts `redpanda.exe --mcp-stdio`, a small bridge that passes its messages on to the running redpanda and starts redpanda in the notification area when it isn't running. The bridge reads the key itself, so it isn't written into Claude Desktop's config.

The tools: `list_accounts`, `list_folders`, `list_messages`, `search_messages`, `read_message`, `read_thread`, `get_attachment`, `list_drafts`, `read_draft`, `create_draft`, `update_draft`, `delete_draft` and `send_mail`. Reading through Claude doesn't mark mail as read. Claude Code and Claude Desktop ask before every tool call they haven't been allowed; keep `send_mail` on asking, so you see every email before it goes out.

The server listens on `127.0.0.1` only, needs the key shown in the settings, and only runs while redpanda does (also in the notification area). Details in [ADR 0008](docs/adr/0008-mcp-server.md) and, for Claude Desktop, [ADR 0010](docs/adr/0010-claude-desktop-bridge.md).

## Privacy

- Everything runs on your computer. Sign-in tokens stay on your machine; the bundled client IDs only identify the app to Google and Microsoft. redpanda talks only to your mail servers, to Google/Microsoft during sign-in, and, while you set up an account, to Thunderbird's autoconfig service and your mail domain's own autoconfig address to look up server settings. For Gmail accounts it reads the "Send mail as" addresses from your Gmail settings. When you unsubscribe from a newsletter, it also contacts that sender's unsubscribe address.
- Mail is cached in a local SQLite database in `%LOCALAPPDATA%\io.github.mkj777.redpanda`. Log files for the last 7 days are kept in its `logs` folder. They hold account ids, folder names and errors, no mail content.
- Passwords and tokens are encrypted (ChaCha20-Poly1305) with a key kept in the Windows Credential Manager. They never reach the user interface or log files. See [ADR 0002](docs/adr/0002-secrets-encrypted-in-sqlite.md).
- With access for Claude Code switched on, Claude Code and Claude Desktop can read and send mail through redpanda's local MCP server. What Claude reads goes to Anthropic like everything else in a Claude conversation. It's off by default.
- No telemetry. The update check only downloads `latest.json` from GitHub.

## Sign-in, providers and platform notes

### Gmail and Outlook sign-in

The installers from Releases include redpanda's own OAuth client IDs, as far as they were set when the release was built. With them, signing in needs no setup:

- **Outlook.com and Microsoft 365** sign in through Microsoft in your browser. Most universities and companies have to approve redpanda first; the wizard has a request to send to their IT.
- **Gmail** signs in through Google too. Google has not verified redpanda yet, so it shows a warning first ("Google hasn't verified this app"): choose **Advanced** and then the link to redpanda. Unverified apps are limited to 100 Google accounts. If sign-in is refused, use an app password instead (needs 2-step verification, create it at [myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords)).

If you build redpanda yourself, the IDs are not included. Register your own clients and put them in `%APPDATA%\redpanda\oauth.json`, or enter the Microsoft one in the wizard, as described in **[docs/OAUTH_SETUP.md](docs/OAUTH_SETUP.md)**. Without them, Gmail works with an app password and every other provider works anyway; only Microsoft accounts need an ID.

### Provider notes

- **GMX / WEB.DE**: enable "POP3/IMAP Abruf" in the web mail settings first.
- **iCloud, Yahoo**: create an app-specific password in your account settings.
- **Telekom (t-online.de)**: use the separate email password, not the Telekom login password.

### Updates, autostart and uninstall (Windows)

Download `redpanda_x.y.z_x64-setup.exe` from [Releases](https://github.com/mkj777/redpanda/releases) and run it. It installs for your user only and needs no administrator rights. The installer isn't code-signed yet, so Windows SmartScreen may warn first: choose **More info** and then **Run anyway**.

- **Updates**: redpanda checks GitHub for a new version shortly after starting and every six hours, and offers to install it. Settings, General shows the version and has a button to check now. Updates are signed; redpanda only installs packages signed with the project's key.
- **Start with Windows**: on by default. redpanda then starts in the notification area without a window. Switch it off under Settings, General.
- **Uninstall** through Windows Settings, Apps. Tick "Delete the application data" to remove the local mail cache too, including the encrypted passwords and tokens. The encryption key stays in the Windows Credential Manager under "redpanda" until you delete it there.

### macOS

Overlay title bar with the system traffic lights, master key in the Keychain, universal DMG signed with a Developer ID certificate and notarized. Updates replace the app in place, so it has to run from Applications. Not built on macOS yet: dragging attachments out of the window and registering as the default mail app.

## Measuring speed

`src-tauri/bench` makes up a mailbox (6 accounts, 200,000 mails by default) and an IMAP server that answers after a set delay and counts its traffic. `cargo run --release --example bench` measures the first sync (`seed`), the database (`db`) and the regular sync (`sync`). `node scripts/bench-app.mjs` measures the running app from the click to the picture. It runs in a profile of its own: `REDPANDA_PROFILE=<name>` gives redpanda another data folder, key and window, so an installed redpanda is never touched. `tests/sync.rs` uses the same server to check that mails and flags stay those of the server.

## Checks and code review (CI)

`scripts/check.sh` runs the types, tests and build of the frontend, the copy check, and format, clippy and tests of the Rust side. With `web` it checks the website instead: types, build, Playwright, Lighthouse and its copy. That part needs the packages in `web/` and Chromium, so it only runs by name. The jobs `frontend`, `rust` and `website` of `ci.yml` call it with their part; `greenmail` runs the tests that need a mail server. `scripts/ci-scope.mjs` picks the jobs by the changed files: only changes under `web/` run `website` alone, changes elsewhere run the app jobs, and changes to `.github/` or the check scripts run all of them. A draft pull request runs none until it is ready for review.

`claude-review.yml` only says when a review starts. The review, the fixer and their rules are in [mkj777/claude-review](https://github.com/mkj777/claude-review), shared by several repositories: one review once a pull request is ready, then one fixer if there are findings. The label `review-again` starts a further one. What this repository adds: the fixer's changes must pass `scripts/check.sh` on Windows before they are pushed, or only the copy check when just docs changed. With the label `auto-merge`, which only the user sets, the pull request is then merged once all checks are green; without it the user merges.
