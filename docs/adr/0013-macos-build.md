# 0013: macOS build and distribution

Status: accepted

## Decision

- **Window**: `tauri.macos.conf.json` keeps the native frame with an overlay title bar (`titleBarStyle: Overlay`), so the traffic lights stay and the page draws the rest. The Windows caption buttons and the snap overlay are not used on macOS.
- **Secrets**: the master key lives in the macOS Keychain (`keyring` with `apple-native`).
- **Release**: the tag workflow builds a universal `.dmg` and `.app.tar.gz` on `macos-latest`, signs with the Developer ID Application certificate and notarizes with an App Store Connect API key (secrets `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_P8`). A first job creates one draft release for both platforms so `latest.json` lists all of them.
- **Updates**: the same `tauri-plugin-updater` and minisign key as on Windows, no App Store needed. The app has to run from /Applications because the updater replaces the bundle in place.

## Consequences

- Dragging attachments out and the default mail app (`mailto:` via an Info.plist URL type) are not done on macOS yet.
- The menu bar icon is the colored app icon, not a template image.
