<p align="center"><img src="src-tauri/icons/128x128@2x.png" width="96" alt=""></p>

# redpanda

A minimal mail client that puts Gmail, Outlook/Microsoft 365 and any IMAP mailbox in one quiet window. Also known as Red Panda Mail: [redpandamail.app](https://www.redpandamail.app)

<p align="center"><img src="docs/screenshot.png" width="860" alt="redpanda with sample mail, half in light and half in dark mode"></p>

## Features

- All accounts in one window, with unified inbox, unread and starred views
- Sign in with Google or Microsoft in your browser, or use a password for any other provider, with server settings found automatically
- Instant offline search over mail text and attachment names, and push through IMAP IDLE
- Private by default: mail HTML is sanitized, remote images stay blocked until you allow them, no telemetry
- Newsletter overview with one-click unsubscribe
- Optional MCP server so Claude Code and Claude Desktop can read and send your mail

## Installation

Download the installer from [redpandamail.app](https://www.redpandamail.app) or [Releases](https://github.com/mkj777/redpanda/releases).

- **macOS** 11 or newer, Apple Silicon and Intel: open `redpanda_x.y.z_universal.dmg` and drag redpanda to Applications. Start it from there so it can update itself.
- **Windows** 10 or 11: run `redpanda_x.y.z_x64-setup.exe`. It isn't code-signed yet, so SmartScreen may warn: choose **More info**, then **Run anyway**.

redpanda checks for updates on its own and asks before installing. More in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Development

Requirements: [Rust](https://rustup.rs) stable, [Node.js](https://nodejs.org) 22 or newer, [pnpm](https://pnpm.io) 11, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system.

```sh
pnpm install
pnpm tauri dev           # run with hot reload
bash scripts/check.sh    # build, types and tests, on Windows in Git Bash
```

Self-built binaries don't include the Google and Microsoft client IDs; a Microsoft one can be entered when adding an account, see [docs/OAUTH_SETUP.md](docs/OAUTH_SETUP.md).

## Build

```sh
pnpm tauri build    # MSI/NSIS on Windows, .app/.dmg on macOS, in src-tauri/target/release/bundle
```

Releases are built by GitHub Actions: push a tag like `v0.1.103` and the workflow builds, signs and notarizes the installers into one draft release, which you publish by hand. It needs the secrets for the OAuth client IDs, the update signing key and, for macOS, the Apple Developer ID certificate and an App Store Connect API key (`APPLE_*`, see `.github/workflows/release.yml`).

## License

[MIT](LICENSE)
